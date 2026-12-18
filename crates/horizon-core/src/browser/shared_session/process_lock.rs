//! Cross-process advisory locks for persistent local browser profiles.
//!
//! Each persistent `(profile_root, profile_id, engine)` pair uses a hidden
//! sibling lock file `<profile_root>/.<safe_local_id(profile_id)>-<engine>.lock`
//! outside `<profile_root>/<safe_local_id(profile_id)>/`. Keeping the lock file
//! in `<profile_root>` ensures profile listing ignores it as a non-directory
//! and `clear`/`delete` never remove a held lock file.
//!
//! Lock files are intentionally never unlinked: unlinking a `flock`-locked file
//! on Unix allows a second process to create and lock a new inode at the same
//! path while the first process still holds the lock on the unlinked inode.

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

use browserctl_control::paths::safe_local_id;
use browserctl_core::BackendKind;

const LOCKABLE_BACKENDS: [&str; 2] = ["chromium", "firefox"];

/// Held non-blocking exclusive advisory lock on a persistent profile engine.
///
/// The OS releases the lock automatically when this handle drops or the
/// owning Horizon process exits.
#[derive(Debug)]
pub(super) struct ProfileProcessLock {
    _file: File,
}

/// Result of attempting to acquire a cross-process persistent-profile lock.
#[derive(Debug)]
pub(super) enum LockAcquireOutcome {
    Acquired(ProfileProcessLock),
    HeldByOtherProcess,
    Unavailable(io::Error),
}

/// Failure while taking existing cross-process locks before mutating a profile.
#[derive(Debug)]
pub(in crate::browser) enum ProfileMutationLockError {
    Busy,
    SymlinkRefused(PathBuf),
    Io(io::Error),
}

/// Exclusive advisory locks held across a `browser_profile` `clear` or `delete`.
#[derive(Debug)]
pub(in crate::browser) struct ProfileMutationLocks {
    _locks: Vec<ProfileProcessLock>,
}

/// Directory name used for `backend` in profile lock filenames.
pub(super) const fn backend_dir_name(backend: BackendKind) -> &'static str {
    match backend {
        BackendKind::ChromiumCdp => "chromium",
        BackendKind::FirefoxBidi => "firefox",
        BackendKind::SafariWebDriver => "safari",
    }
}

/// Advisory lock file path for `(profile_root, profile_id, backend_dir)`.
#[must_use]
pub(in crate::browser) fn lock_file_path(profile_root: &Path, profile_id: &str, backend_dir: &str) -> PathBuf {
    // `.lock` files are never unlinked to avoid Unix flock inode races.
    profile_root.join(format!(".{}-{backend_dir}.lock", safe_local_id(profile_id)))
}

/// Non-blocking attempt to acquire the exclusive advisory lock for a persistent
/// profile engine.
pub(super) fn try_acquire_lock(profile_root: &Path, profile_id: &str, backend: BackendKind) -> LockAcquireOutcome {
    if let Err(error) = ensure_profile_root_dir(profile_root) {
        return LockAcquireOutcome::Unavailable(error);
    }
    let lock_path = lock_file_path(profile_root, profile_id, backend_dir_name(backend));
    let file = match open_lock_file_for_acquire(&lock_path) {
        Ok(file) => file,
        Err(error) => return LockAcquireOutcome::Unavailable(error),
    };
    match file.try_lock() {
        Ok(()) => LockAcquireOutcome::Acquired(ProfileProcessLock { _file: file }),
        Err(TryLockError::WouldBlock) => LockAcquireOutcome::HeldByOtherProcess,
        Err(TryLockError::Error(error)) => LockAcquireOutcome::Unavailable(error),
    }
}

/// Non-blocking probe for whether any Horizon process currently holds an
/// exclusive advisory lock on `profile_id` under `profile_root`.
///
/// Uses a read-only shared lock probe so concurrent `list_profiles` calls never
/// block each other and never create new `.lock` files.
pub(in crate::browser) fn is_profile_locked_across_processes(profile_root: &Path, profile_id: &str) -> bool {
    for backend_dir in LOCKABLE_BACKENDS {
        let lock_path = lock_file_path(profile_root, profile_id, backend_dir);
        let Ok(meta) = std::fs::symlink_metadata(&lock_path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            continue;
        }
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.custom_flags(libc::O_NOFOLLOW);
        }
        let file = match options.open(&lock_path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => {
                tracing::debug!(
                    path = %lock_path.display(),
                    %error,
                    "cannot open browser profile lock file for probe"
                );
                continue;
            }
        };
        match file.try_lock_shared() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return true,
            Err(TryLockError::Error(error)) => {
                tracing::debug!(
                    path = %lock_path.display(),
                    %error,
                    "browser profile lock probe failed"
                );
            }
        }
    }
    false
}

/// Non-blocking acquisition of any existing `.lock` files for `profile_id` so
/// `clear` and `delete` refuse active profiles across Horizon processes and
/// hold the lock until disk mutation completes without creating new lock files.
pub(in crate::browser) fn try_lock_existing_profile_locks(
    profile_root: &Path,
    profile_id: &str,
) -> Result<ProfileMutationLocks, ProfileMutationLockError> {
    let mut locks = Vec::new();
    for backend_dir in LOCKABLE_BACKENDS {
        let lock_path = lock_file_path(profile_root, profile_id, backend_dir);
        match std::fs::symlink_metadata(&lock_path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(ProfileMutationLockError::SymlinkRefused(lock_path));
                }
                if !meta.is_file() {
                    continue;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(ProfileMutationLockError::Io(error)),
        }
        let mut options = OpenOptions::new();
        options.read(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.custom_flags(libc::O_NOFOLLOW);
        }
        let file = match options.open(&lock_path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) if is_symlink_loop(&error) => {
                return Err(ProfileMutationLockError::SymlinkRefused(lock_path));
            }
            Err(error) => return Err(ProfileMutationLockError::Io(error)),
        };
        match file.try_lock() {
            Ok(()) => locks.push(ProfileProcessLock { _file: file }),
            Err(TryLockError::WouldBlock) => return Err(ProfileMutationLockError::Busy),
            Err(TryLockError::Error(error)) => return Err(ProfileMutationLockError::Io(error)),
        }
    }
    Ok(ProfileMutationLocks { _locks: locks })
}

fn ensure_profile_root_dir(profile_root: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(profile_root) {
        Ok(meta) => verify_real_directory(profile_root, &meta),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            create_private_dir_all(profile_root)?;
            let meta = std::fs::symlink_metadata(profile_root)?;
            verify_real_directory(profile_root, &meta)
        }
        Err(error) => Err(error),
    }
}

fn verify_real_directory(path: &Path, meta: &std::fs::Metadata) -> io::Result<()> {
    if meta.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("refusing to follow symlinked profile root {}", path.display()),
        ));
    }
    if !meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotADirectory,
            format!("profile root {} is not a directory", path.display()),
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn create_private_dir_all(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;

    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(path)
}

#[cfg(not(unix))]
fn create_private_dir_all(path: &Path) -> io::Result<()> {
    std::fs::create_dir_all(path)
}

fn open_lock_file_for_acquire(lock_path: &Path) -> io::Result<File> {
    if let Ok(meta) = std::fs::symlink_metadata(lock_path)
        && meta.file_type().is_symlink()
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("refusing to follow symlinked lock file {}", lock_path.display()),
        ));
    }
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let file = options.open(lock_path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is not a regular lock file", lock_path.display()),
        ));
    }
    Ok(file)
}

#[cfg(unix)]
fn is_symlink_loop(error: &io::Error) -> bool {
    error.raw_os_error() == Some(libc::ELOOP)
}

#[cfg(not(unix))]
const fn is_symlink_loop(_error: &io::Error) -> bool {
    false
}

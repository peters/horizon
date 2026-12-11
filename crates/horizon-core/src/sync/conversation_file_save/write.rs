//! Safe on-disk writer for away-side conversation sent-file saves.
//!
//! Writes streamed chunks to a private `.horizon-<uuid>.part` file (`create_new`, mode `0600`,
//! `O_NOFOLLOW`) inside an opened directory handle (`O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC`),
//! flushes with `sync_all`, reserves the first free final name (`name.ext`, `name (2).ext`, ...,
//! up to 1000 tries, `create_new`, mode `0600`), and renames the part file over that reservation.
//! On macOS the part file gets the download mark (`com.apple.quarantine`) before the first byte.
//! Cleans up `.part` files (and any empty reservation) on failure, cancel, or drop, and prunes
//! stale `.horizon-<uuid>.part` regular files older than one day (scanning at most 64 entries)
//! at the start of each save.

use std::fs::{DirBuilder, File};
use std::io::{ErrorKind, Write as _};
use std::os::fd::OwnedFd;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rustix::fs::{AtFlags, CWD, Dir, FileType, Mode, OFlags, fstat, openat, renameat, statat, unlinkat};
use rustix::io::Errno;
use uuid::Uuid;

use super::name::split_stem_and_extension;

/// Maximum number of candidate final names tried (`name.ext`, `name (2).ext`, ..., `name (1000).ext`).
pub const MAX_FINAL_NAME_TRIES: u32 = 1_000;

/// Age threshold after which stale `.horizon-<uuid>.part` files are removed on save start (1 day).
pub const STALE_PART_MAX_AGE: Duration = Duration::from_hours(24);

/// Maximum directory entries examined when pruning stale `.part` files.
pub const MAX_STALE_PART_SCAN_ENTRIES: usize = 64;

const PART_PREFIX: &str = ".horizon-";
const PART_SUFFIX: &str = ".part";

const DIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

const PRIVATE_CREATE_FLAGS: OFlags = OFlags::WRONLY
    .union(OFlags::CREATE)
    .union(OFlags::EXCL)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

const PRIVATE_FILE_MODE: Mode = Mode::from_raw_mode(0o600);

fn errno_to_kind(err: Errno) -> ErrorKind {
    std::io::Error::from_raw_os_error(err.raw_os_error()).kind()
}

pub(crate) fn is_part_file_name(name: &str) -> bool {
    name.strip_prefix(PART_PREFIX)
        .and_then(|rest| rest.strip_suffix(PART_SUFFIX))
        .is_some_and(|id| id.len() == 36 && Uuid::try_parse(id).is_ok())
}

fn new_part_file_name() -> String {
    format!("{PART_PREFIX}{}{PART_SUFFIX}", Uuid::new_v4())
}

fn candidate_final_name(base_name: &str, attempt: u32) -> String {
    if attempt == 0 {
        return base_name.to_owned();
    }
    let suffix_num = attempt + 1;
    match split_stem_and_extension(base_name) {
        (stem, Some(ext)) => format!("{stem} ({suffix_num}).{ext}"),
        (stem, None) => format!("{stem} ({suffix_num})"),
    }
}

/// Open `target_dir` without following a symlink at the target path, creating missing
/// directories with mode `0700` when the folder does not yet exist.
pub(crate) fn open_or_create_target_dir(target_dir: &Path) -> Result<OwnedFd, ErrorKind> {
    match openat(CWD, target_dir, DIR_FLAGS, Mode::empty()) {
        Ok(fd) => return verify_dir_fd(fd),
        Err(Errno::NOENT) => {}
        Err(err) => return Err(errno_to_kind(err)),
    }

    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(target_dir)
        .map_err(|err| err.kind())?;

    let fd = openat(CWD, target_dir, DIR_FLAGS, Mode::empty()).map_err(errno_to_kind)?;
    verify_dir_fd(fd)
}

fn verify_dir_fd(fd: OwnedFd) -> Result<OwnedFd, ErrorKind> {
    let st = fstat(&fd).map_err(errno_to_kind)?;
    if FileType::from_raw_mode(st.st_mode) != FileType::Directory {
        return Err(ErrorKind::InvalidInput);
    }
    Ok(fd)
}

/// Remove regular `.horizon-<uuid>.part` files older than [`STALE_PART_MAX_AGE`] inside `dir_fd`.
/// Never follows symlinks and inspects at most [`MAX_STALE_PART_SCAN_ENTRIES`] entries.
pub(crate) fn cleanup_stale_part_files(dir_fd: &OwnedFd, now: SystemTime) {
    let Ok(iter_fd) = openat(dir_fd, ".", DIR_FLAGS, Mode::empty()) else {
        return;
    };
    let Ok(dir) = Dir::new(iter_fd) else {
        return;
    };
    let mut examined = 0usize;
    for entry in dir {
        let Ok(entry) = entry else {
            break;
        };
        let Ok(name) = entry.file_name().to_str() else {
            continue;
        };
        if name == "." || name == ".." {
            continue;
        }
        examined += 1;
        if examined > MAX_STALE_PART_SCAN_ENTRIES {
            break;
        }
        if !is_part_file_name(name) {
            continue;
        }
        let Ok(st) = statat(dir_fd, name, AtFlags::SYMLINK_NOFOLLOW) else {
            continue;
        };
        if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
            continue;
        }
        let Ok(secs) = u64::try_from(st.st_mtime) else {
            continue;
        };
        let nsecs = u32::try_from(st.st_mtime_nsec).unwrap_or(0);
        let mtime = UNIX_EPOCH + Duration::new(secs, nsecs);
        if now.duration_since(mtime).is_ok_and(|age| age > STALE_PART_MAX_AGE) {
            let _ = unlinkat(dir_fd, name, AtFlags::empty());
        }
    }
}

/// Guard that unlinks a freshly created empty final-name reservation unless disarmed after rename.
struct ReservationGuard<'a> {
    dir_fd: &'a OwnedFd,
    name: String,
    disarmed: bool,
}

impl Drop for ReservationGuard<'_> {
    fn drop(&mut self) {
        if !self.disarmed {
            let _ = unlinkat(self.dir_fd, self.name.as_str(), AtFlags::empty());
        }
    }
}

/// Streaming writer for one conversation sent-file save.
///
/// Dropping an uncommitted `PartFileWriter` removes its `.horizon-<uuid>.part` file.
pub(crate) struct PartFileWriter {
    target_dir: PathBuf,
    dir_fd: OwnedFd,
    part_name: String,
    file: Option<File>,
    bytes_written: u64,
    committed: bool,
}

impl PartFileWriter {
    /// Open or create `target_dir`, prune stale `.part` files, and create a new private `.part` file.
    pub(crate) fn start(target_dir: PathBuf, now: SystemTime) -> Result<Self, ErrorKind> {
        let dir_fd = open_or_create_target_dir(&target_dir)?;
        cleanup_stale_part_files(&dir_fd, now);

        let part_name = new_part_file_name();
        let fd = openat(&dir_fd, part_name.as_str(), PRIVATE_CREATE_FLAGS, PRIVATE_FILE_MODE).map_err(errno_to_kind)?;
        let st = fstat(&fd).map_err(errno_to_kind)?;
        if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
            drop(fd);
            let _ = unlinkat(&dir_fd, part_name.as_str(), AtFlags::empty());
            return Err(ErrorKind::InvalidInput);
        }
        // A file system without extended attributes must not stop the save.
        #[cfg(target_os = "macos")]
        if let Err(err) = super::quarantine::mark_downloaded(&fd, now) {
            tracing::warn!(
                kind = ?errno_to_kind(err),
                "could not set the download mark on a conversation file save"
            );
        }

        Ok(Self {
            target_dir,
            dir_fd,
            part_name,
            file: Some(File::from(fd)),
            bytes_written: 0,
            committed: false,
        })
    }

    pub(crate) const fn bytes_written(&self) -> u64 {
        self.bytes_written
    }

    #[cfg(test)]
    pub(crate) fn part_name(&self) -> &str {
        &self.part_name
    }

    /// Append one chunk of bytes to the part file.
    pub(crate) fn write_chunk(&mut self, data: &[u8]) -> Result<(), ErrorKind> {
        let Some(file) = self.file.as_mut() else {
            return Err(ErrorKind::InvalidInput);
        };
        file.write_all(data).map_err(|err| err.kind())?;
        self.bytes_written = self
            .bytes_written
            .checked_add(data.len() as u64)
            .ok_or(ErrorKind::InvalidData)?;
        Ok(())
    }

    /// Verify the written and on-disk byte counts equal `expected_total_size`, call `sync_all`,
    /// reserve the first free final name (`create_new`, mode `0600`), and rename the part file
    /// over that reservation.
    pub(crate) fn finish_and_commit(
        mut self,
        expected_total_size: u64,
        safe_base_name: &str,
    ) -> Result<PathBuf, CommitError> {
        if self.bytes_written != expected_total_size {
            return Err(CommitError::SizeMismatch);
        }
        let Some(file) = self.file.take() else {
            return Err(CommitError::Disk(ErrorKind::InvalidInput));
        };
        file.sync_all().map_err(|err| CommitError::Disk(err.kind()))?;
        let meta = file.metadata().map_err(|err| CommitError::Disk(err.kind()))?;
        if !meta.is_file() || meta.len() != expected_total_size {
            return Err(CommitError::SizeMismatch);
        }
        drop(file);

        for attempt in 0..MAX_FINAL_NAME_TRIES {
            let candidate = candidate_final_name(safe_base_name, attempt);
            let res_fd = match openat(
                &self.dir_fd,
                candidate.as_str(),
                PRIVATE_CREATE_FLAGS,
                PRIVATE_FILE_MODE,
            ) {
                Ok(fd) => fd,
                Err(Errno::EXIST) => continue,
                Err(err) => return Err(CommitError::Disk(errno_to_kind(err))),
            };
            let mut reservation = ReservationGuard {
                dir_fd: &self.dir_fd,
                name: candidate,
                disarmed: false,
            };
            let st = fstat(&res_fd).map_err(|err| CommitError::Disk(errno_to_kind(err)))?;
            drop(res_fd);
            if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
                return Err(CommitError::Disk(ErrorKind::InvalidInput));
            }
            renameat(
                &self.dir_fd,
                self.part_name.as_str(),
                &self.dir_fd,
                reservation.name.as_str(),
            )
            .map_err(|err| CommitError::Disk(errno_to_kind(err)))?;
            reservation.disarmed = true;
            self.committed = true;
            return Ok(self.target_dir.join(&reservation.name));
        }

        Err(CommitError::Disk(ErrorKind::AlreadyExists))
    }
}

impl Drop for PartFileWriter {
    fn drop(&mut self) {
        self.file = None;
        if !self.committed {
            let _ = unlinkat(&self.dir_fd, self.part_name.as_str(), AtFlags::empty());
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CommitError {
    Disk(ErrorKind),
    SizeMismatch,
}

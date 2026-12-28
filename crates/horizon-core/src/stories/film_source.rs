//! Story film source types, selection precedence, and safe local `show:` file
//! opening for `story-films-v1`.
//!
//! For each finished piece, film source selection checks:
//! 1. The local file named by a `show:` line (within the session's folder).
//! 2. The first moving picture in the description of its pull request.
//! 3. None (the still picture stays).

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read as _, Seek as _, SeekFrom};
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::{Component, Path, PathBuf};

use horizon_sync_protocol::MAX_STORY_FILM_BYTES;
use sha2::{Digest as _, Sha256};

use super::film_media::{FilmInspectError, FilmMetadata, inspect_film_reader};

/// Origin of a story piece's moving picture on the home workstation.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum StoryFilmSource {
    /// Local file named by an agent's `show:` line inside `session_folder`.
    ShowFile { session_folder: PathBuf, path: PathBuf },
    /// First moving picture in the rendered description of a pull request.
    PullRequest { repository: String, number: u64 },
}

/// Selects the film source of a finished piece in precedence order:
/// 1. `show:` file if present,
/// 2. pull request moving picture if present,
/// 3. `None`.
#[must_use]
pub fn select_piece_film_source(
    show_file: Option<(PathBuf, PathBuf)>,
    pr_with_film: Option<(String, u64)>,
) -> Option<StoryFilmSource> {
    if let Some((session_folder, path)) = show_file {
        return Some(StoryFilmSource::ShowFile { session_folder, path });
    }
    pr_with_film.map(|(repository, number)| StoryFilmSource::PullRequest { repository, number })
}

/// Typed refusal reasons when opening a `show:` file. Never logs or embeds paths.
#[derive(Debug, thiserror::Error)]
pub enum ShowFileError {
    #[error("show file was not found")]
    NotFound,
    #[error("show file lies outside the session folder")]
    OutsideSessionFolder,
    #[error("show file path contains a symbolic link")]
    Symlink,
    #[error("show file is not a regular file")]
    NotRegularFile,
    #[error("show file is not owned by the current user")]
    WrongUser,
    #[error("show file I/O error: {0}")]
    Io(#[from] io::Error),
}

/// Typed error when opening and inspecting a local `show:` film file.
#[derive(Debug, thiserror::Error)]
pub enum ShowFileInspectError {
    #[error(transparent)]
    Open(#[from] ShowFileError),
    #[error(transparent)]
    Inspect(#[from] FilmInspectError),
}

/// Returns the effective UID of the current process on Unix, or `0` on non-Unix.
#[must_use]
pub fn current_user_uid() -> u32 {
    #[cfg(unix)]
    {
        rustix::process::geteuid().as_raw()
    }
    #[cfg(not(unix))]
    {
        0
    }
}

/// Opens `candidate` as a regular file strictly inside `session_folder` owned by
/// `expected_uid`, with no symbolic link at any component, using `O_NOFOLLOW`,
/// and re-verifying file type, owner, and inode after opening.
///
/// # Errors
/// Returns [`ShowFileError`] if `candidate` escapes `session_folder`, traverses
/// a symlink, is not a regular file, belongs to another user, or cannot be opened.
pub fn open_show_file(session_folder: &Path, candidate: &Path, expected_uid: u32) -> Result<File, ShowFileError> {
    let canon_folder = fs::canonicalize(session_folder).map_err(map_open_io)?;
    let folder_meta = fs::symlink_metadata(&canon_folder).map_err(map_open_io)?;
    if folder_meta.file_type().is_symlink() || !folder_meta.file_type().is_dir() {
        return Err(ShowFileError::OutsideSessionFolder);
    }

    let rel = relative_inside_folder(session_folder, &canon_folder, candidate)?;
    let mut walked = canon_folder.clone();
    for component in rel.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => {
                walked.push(part);
                let meta = fs::symlink_metadata(&walked).map_err(map_open_io)?;
                if meta.file_type().is_symlink() {
                    return Err(ShowFileError::Symlink);
                }
            }
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(ShowFileError::OutsideSessionFolder);
            }
        }
    }

    if walked == canon_folder {
        return Err(ShowFileError::NotRegularFile);
    }
    let pre = fs::symlink_metadata(&walked).map_err(map_open_io)?;
    if pre.file_type().is_symlink() {
        return Err(ShowFileError::Symlink);
    }
    if !pre.file_type().is_file() {
        return Err(ShowFileError::NotRegularFile);
    }
    #[cfg(unix)]
    if pre.uid() != expected_uid {
        return Err(ShowFileError::WrongUser);
    }

    let canon_target = fs::canonicalize(&walked).map_err(map_open_io)?;
    if !canon_target.starts_with(&canon_folder) || canon_target == canon_folder {
        return Err(ShowFileError::OutsideSessionFolder);
    }

    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    // Without `O_NONBLOCK`, a named pipe that takes the place of the file now stops this thread.
    opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let file = opts.open(&canon_target).map_err(|err| {
        #[cfg(unix)]
        if err.raw_os_error() == Some(libc::ELOOP) {
            return ShowFileError::Symlink;
        }
        map_open_io(err)
    })?;

    // Check again on the open file descriptor to close TOCTOU swaps.
    let post = file.metadata().map_err(map_open_io)?;
    if !post.file_type().is_file() {
        return Err(ShowFileError::NotRegularFile);
    }
    #[cfg(unix)]
    {
        if post.uid() != expected_uid {
            return Err(ShowFileError::WrongUser);
        }
        if post.dev() != pre.dev() || post.ino() != pre.ino() {
            return Err(ShowFileError::Symlink);
        }
    }
    Ok(file)
}

/// Copies a `show:` file to the empty file `dest`, and returns the metadata and the SHA-256 digest of the copy. The
/// agent can write to its file at the same time, so only the copy is examined.
///
/// # Errors
/// Returns [`ShowFileInspectError`] if safety checks, size limits, or format
/// inspection fail.
pub fn copy_show_film(
    session_folder: &Path,
    candidate: &Path,
    expected_uid: u32,
    dest: &mut File,
) -> Result<(FilmMetadata, [u8; 32]), ShowFileInspectError> {
    let source = open_show_file(session_folder, candidate, expected_uid)?;
    let copied = io::copy(&mut source.take(MAX_STORY_FILM_BYTES + 1), dest).map_err(ShowFileError::Io)?;
    if copied > MAX_STORY_FILM_BYTES {
        return Err(FilmInspectError::TooLarge.into());
    }
    dest.seek(SeekFrom::Start(0)).map_err(ShowFileError::Io)?;
    let metadata = inspect_film_reader(dest, copied)?;
    dest.seek(SeekFrom::Start(0)).map_err(ShowFileError::Io)?;
    let sha256 = sha256_of(dest).map_err(ShowFileError::Io)?;
    Ok((metadata, sha256))
}

fn sha256_of(file: &mut File) -> io::Result<[u8; 32]> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            return Ok(hasher.finalize().into());
        }
        hasher.update(&buffer[..count]);
    }
}

fn relative_inside_folder(
    session_folder: &Path,
    canon_folder: &Path,
    candidate: &Path,
) -> Result<PathBuf, ShowFileError> {
    if candidate.as_os_str().is_empty() {
        return Err(ShowFileError::OutsideSessionFolder);
    }
    let rel = if candidate.is_absolute() {
        candidate
            .strip_prefix(canon_folder)
            .or_else(|_| candidate.strip_prefix(session_folder))
            .map_err(|_| ShowFileError::OutsideSessionFolder)?
            .to_path_buf()
    } else {
        candidate.to_path_buf()
    };
    if rel.as_os_str().is_empty() {
        return Err(ShowFileError::NotRegularFile);
    }
    Ok(rel)
}

fn map_open_io(err: io::Error) -> ShowFileError {
    if err.kind() == ErrorKind::NotFound {
        ShowFileError::NotFound
    } else {
        ShowFileError::Io(err)
    }
}

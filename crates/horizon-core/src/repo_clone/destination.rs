//! Clone destination planning and validation.
//!
//! Destination checks validate the target path before any clone runs and read
//! `.git/config` directly with a size bound when inspecting an existing folder,
//! without spawning `git`.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};

use super::source::{CloneSource, parse_clone_source};

/// Candidate folders under `$HOME` checked in order when no checkout parent is
/// available.
const DEFAULT_CLONE_ROOT_CANDIDATES: &[&str] = &["github", "src", "code", "Projects", "dev"];

/// Most folders that a clone may create above its destination folder, so a typed
/// path such as `~/work/team/repo` works while a mistyped deep path is refused.
pub const MAX_NEW_PARENT_FOLDERS: usize = 8;

/// Maximum bytes read from an existing destination's `.git/config`.
const MAX_GIT_CONFIG_BYTES: usize = 256 * 1024;

/// Result of inspecting a validated clone destination path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DestinationState {
    /// Target path does not exist yet and is ready for cloning.
    Free,
    /// Target path is an existing empty directory.
    EmptyFolder,
    /// Target path is an existing Git checkout whose `origin` remote parsed as
    /// a valid clone source.
    ExistingCheckoutOf(CloneSource),
    /// Target path already exists and cannot be cloned into.
    Occupied,
}

/// Reason a candidate clone destination path was refused.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DestinationError {
    #[error("destination path must be absolute")]
    NotAbsolute,
    #[error("destination folder name is invalid")]
    InvalidName,
    #[error("destination path must not be inside a .git directory")]
    InsideGitDir,
    #[error("destination parent exists but is not a directory")]
    ParentNotDirectory,
    #[error("destination parent does not exist and cannot be created")]
    ParentNotCreatable,
    #[error("could not inspect destination: {0}")]
    Io(String),
}

/// Returns the default clone destination `<clone_root>/<repo>`.
#[must_use]
pub fn default_destination(source: &CloneSource, clone_root: &Path) -> PathBuf {
    clone_root.join(&source.repo)
}

/// Suggests a default clone root folder.
///
/// Chooses the folder that holds the most existing checkouts (breaking ties
/// lexicographically). If `checkouts_parents` is empty, chooses the first
/// existing directory among `~/github`, `~/src`, `~/code`, `~/Projects`, and
/// `~/dev` under `home`, or `home` itself as a fallback.
#[must_use]
pub fn suggest_clone_root<'a>(checkouts_parents: impl IntoIterator<Item = &'a Path>, home: &Path) -> PathBuf {
    let mut counts: HashMap<&'a Path, usize> = HashMap::new();
    for parent in checkouts_parents {
        if parent.as_os_str().is_empty() {
            continue;
        }
        *counts.entry(parent).or_insert(0) += 1;
    }

    if let Some((best, _)) = counts.into_iter().max_by(|(path_a, count_a), (path_b, count_b)| {
        count_a
            .cmp(count_b)
            .then_with(|| path_b.as_os_str().cmp(path_a.as_os_str()))
    }) {
        return best.to_path_buf();
    }

    for name in DEFAULT_CLONE_ROOT_CANDIDATES {
        let candidate = home.join(name);
        if candidate.is_dir() {
            return candidate;
        }
    }

    home.to_path_buf()
}

/// Validates `path` as a clone destination and reports its current state.
///
/// Run off the UI thread because it reads directory metadata and `.git/config`.
///
/// # Errors
///
/// Returns a [`DestinationError`] when the path is relative, has an invalid
/// folder name, lies inside a `.git` folder, or has a parent that cannot be
/// used or created (at most [`MAX_NEW_PARENT_FOLDERS`] new folders).
pub fn check_destination(path: &Path) -> Result<DestinationState, DestinationError> {
    validate_destination_path(path)?;

    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(DestinationState::Free),
        Err(error) => return Err(DestinationError::Io(error.to_string())),
    };

    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Ok(DestinationState::Occupied);
    }

    let mut entries = fs::read_dir(path).map_err(|error| DestinationError::Io(error.to_string()))?;
    let first = entries
        .next()
        .transpose()
        .map_err(|error| DestinationError::Io(error.to_string()))?;
    if first.is_none() {
        return Ok(DestinationState::EmptyFolder);
    }

    if let Some(remote) = read_origin_remote(path) {
        return Ok(DestinationState::ExistingCheckoutOf(remote));
    }

    Ok(DestinationState::Occupied)
}

/// Validates structural and parent-existence requirements on a destination path.
pub(crate) fn validate_destination_path(path: &Path) -> Result<(), DestinationError> {
    if !path.is_absolute() {
        return Err(DestinationError::NotAbsolute);
    }

    for component in path.components() {
        match component {
            Component::CurDir | Component::ParentDir => return Err(DestinationError::InvalidName),
            Component::Normal(part) if part.to_str().is_some_and(is_git_dir_name) => {
                return Err(DestinationError::InsideGitDir);
            }
            Component::RootDir | Component::Prefix(_) | Component::Normal(_) => {}
        }
    }

    let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
        return Err(DestinationError::InvalidName);
    };
    if !is_plain_folder_name(name) {
        return Err(DestinationError::InvalidName);
    }

    let Some(parent) = path.parent() else {
        return Err(DestinationError::InvalidName);
    };
    validate_parent(parent)
}

/// `.git` in any letter case: a volume that ignores case (the macOS default) opens the Git
/// folder through `.GIT` too.
fn is_git_dir_name(name: &str) -> bool {
    name.eq_ignore_ascii_case(".git")
}

fn is_plain_folder_name(name: &str) -> bool {
    if name.is_empty() || name == "." || name == ".." || is_git_dir_name(name) {
        return false;
    }
    if name.starts_with('-') {
        return false;
    }
    !name.chars().any(|ch| ch.is_control() || ch == '/' || ch == '\\')
}

fn validate_parent(parent: &Path) -> Result<(), DestinationError> {
    missing_parent_folders(parent).map(|_| ())
}

/// Returns the folders from `parent` upward that do not exist yet, the topmost first, so a
/// caller can create them in order. The first folder that exists must be a directory.
pub(crate) fn missing_parent_folders(parent: &Path) -> Result<Vec<PathBuf>, DestinationError> {
    let mut missing = Vec::new();
    for ancestor in parent.ancestors() {
        match fs::metadata(ancestor) {
            Ok(meta) if meta.is_dir() => {
                missing.reverse();
                return Ok(missing);
            }
            Ok(_) if missing.is_empty() => return Err(DestinationError::ParentNotDirectory),
            Ok(_) => return Err(DestinationError::ParentNotCreatable),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if missing.len() == MAX_NEW_PARENT_FOLDERS {
                    return Err(DestinationError::ParentNotCreatable);
                }
                missing.push(ancestor.to_path_buf());
            }
            // A file higher up makes the lookup fail with "not a directory".
            Err(error) if error.kind() == std::io::ErrorKind::NotADirectory => {
                return Err(DestinationError::ParentNotCreatable);
            }
            Err(error) => return Err(DestinationError::Io(error.to_string())),
        }
    }
    Err(DestinationError::ParentNotCreatable)
}

fn read_origin_remote(dir: &Path) -> Option<CloneSource> {
    let git_dir = dir.join(".git");
    let git_meta = fs::symlink_metadata(&git_dir).ok()?;
    if git_meta.file_type().is_symlink() || !git_meta.is_dir() {
        return None;
    }

    let config_path = git_dir.join("config");
    let config_meta = fs::symlink_metadata(&config_path).ok()?;
    if config_meta.file_type().is_symlink() || !config_meta.is_file() {
        return None;
    }

    let file = File::open(&config_path).ok()?;
    let limit = u64::try_from(MAX_GIT_CONFIG_BYTES).ok()?.saturating_add(1);
    let mut bytes = Vec::new();
    file.take(limit).read_to_end(&mut bytes).ok()?;
    if bytes.len() > MAX_GIT_CONFIG_BYTES {
        return None;
    }

    let content = std::str::from_utf8(&bytes).ok()?;
    let url = parse_origin_url_from_git_config(content)?;
    parse_clone_source(url)
}

fn parse_origin_url_from_git_config(content: &str) -> Option<&str> {
    let mut in_origin_section = false;
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(section) = line.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
            in_origin_section = is_origin_remote_section(section.trim());
            continue;
        }
        if !in_origin_section {
            continue;
        }
        if let Some((key, value)) = line.split_once('=')
            && key.trim().eq_ignore_ascii_case("url")
        {
            let value = value.trim().trim_matches('"');
            if !value.is_empty() {
                return Some(value);
            }
        }
    }
    None
}

fn is_origin_remote_section(section: &str) -> bool {
    let Some(rest) = section.strip_prefix("remote") else {
        return false;
    };
    let rest = rest.trim();
    rest == "\"origin\""
}

//! Bounded, process-free Git branch reader for recent folders.
//!
//! Reads `.git/HEAD` directly from regular files without starting `git`.
//! Supports a `.git` file with a single `gitdir:` indirection for worktrees
//! and submodules. Refuses symbolic links, pipes, devices, and files larger
//! than [`MAX_GIT_HEAD_BYTES`].

use std::fs::File;
use std::io::Read as _;
use std::path::{Path, PathBuf};

/// Maximum bytes read from `.git` (worktree pointer) or `HEAD`.
pub const MAX_GIT_HEAD_BYTES: u64 = 4 * 1024;

/// Maximum characters accepted in a branch name parsed from `HEAD`.
const MAX_BRANCH_CHARS: usize = 200;

/// Short object name length shown for a detached `HEAD`.
const DETACHED_SHORT_LEN: usize = 7;

/// Read the current branch name or short detached commit hash for `folder`.
///
/// Runs only bounded regular-file reads and never spawns a subprocess.
/// Call this on a worker thread, never on the UI thread.
#[must_use]
pub fn read_git_branch(folder: &Path) -> Option<String> {
    let dot_git = folder.join(".git");
    let metadata = std::fs::symlink_metadata(&dot_git).ok()?;
    if metadata.file_type().is_symlink() {
        return None;
    }

    let head_path = if metadata.is_dir() {
        dot_git.join("HEAD")
    } else if metadata.is_file() {
        let pointer = read_bounded_regular_file(&dot_git, MAX_GIT_HEAD_BYTES)?;
        let gitdir = parse_gitdir_pointer(folder, &pointer)?;
        let gitdir_meta = std::fs::symlink_metadata(&gitdir).ok()?;
        if gitdir_meta.file_type().is_symlink() || !gitdir_meta.is_dir() {
            return None;
        }
        gitdir.join("HEAD")
    } else {
        return None;
    };

    let head = read_bounded_regular_file(&head_path, MAX_GIT_HEAD_BYTES)?;
    parse_head_contents(&head)
}

fn parse_gitdir_pointer(folder: &Path, contents: &str) -> Option<PathBuf> {
    let first_line = contents.lines().next()?;
    let raw = first_line.strip_prefix("gitdir:")?.trim();
    if raw.is_empty() || raw.contains('\0') {
        return None;
    }
    let path = Path::new(raw);
    if path.is_absolute() {
        Some(path.to_path_buf())
    } else {
        Some(folder.join(path))
    }
}

fn parse_head_contents(contents: &str) -> Option<String> {
    let line = contents.lines().next()?.trim();
    if let Some(rest) = line.strip_prefix("ref:") {
        let target = rest.trim();
        let branch = target.strip_prefix("refs/heads/")?;
        if branch.is_empty() || branch.chars().any(char::is_control) || branch.chars().count() > MAX_BRANCH_CHARS {
            return None;
        }
        return Some(branch.to_string());
    }

    if (line.len() == 40 || line.len() == 64) && line.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Some(line[..DETACHED_SHORT_LEN].to_ascii_lowercase());
    }

    None
}

fn read_bounded_regular_file(path: &Path, max_bytes: u64) -> Option<String> {
    let file = open_regular_file_nofollow(path)?;
    let mut bytes = Vec::new();
    file.take(max_bytes + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > max_bytes {
        return None;
    }
    String::from_utf8(bytes).ok()
}

#[cfg(unix)]
fn open_regular_file_nofollow(path: &Path) -> Option<File> {
    use rustix::fs::{Mode, OFlags};

    let fd = rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    let file = File::from(fd);
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() {
        return None;
    }
    Some(file)
}

#[cfg(not(unix))]
fn open_regular_file_nofollow(path: &Path) -> Option<File> {
    let metadata = std::fs::symlink_metadata(path).ok()?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return None;
    }
    let file = File::open(path).ok()?;
    let opened_meta = file.metadata().ok()?;
    if !opened_meta.is_file() {
        return None;
    }
    Some(file)
}

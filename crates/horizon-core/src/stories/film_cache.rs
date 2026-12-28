//! On-disk cache for story films at `<horizon home>/story-films/`.
//!
//! Directory permissions are `0700` and cached files are `0600`, named by
//! lowercase hexadecimal SHA-256 digest. Writes always land in a temporary file
//! first and move into place with `rename`. Deletion of any file or the whole
//! folder is safe; callers re-fetch when a cached entry is missing.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use uuid::Uuid;

/// Subdirectory under `<horizon home>` storing cached story films.
pub const STORY_FILMS_DIR_NAME: &str = "story-films";

/// Default total byte ceiling for the story film cache (500 MiB).
pub const DEFAULT_STORY_FILM_CACHE_MAX_BYTES: u64 = 500 * 1024 * 1024;

/// First part of the name of a file that is not complete.
const TEMP_FILE_PREFIX: &str = ".tmp-";

/// Default maximum number of cached film files.
pub const DEFAULT_STORY_FILM_CACHE_MAX_FILES: usize = 200;

/// Typed errors returned by [`StoryFilmCache`]. Never includes file paths or URLs.
#[derive(Debug, thiserror::Error)]
pub enum StoryFilmCacheError {
    #[error("story film cache path is unsafe: {0}")]
    UnsafePath(&'static str),
    #[error("story film hash is invalid")]
    InvalidHash,
    #[error("story film cache I/O error: {0}")]
    Io(#[from] io::Error),
}

/// Formats a 32-byte SHA-256 digest as 64 lowercase hexadecimal characters.
#[must_use]
pub fn format_sha256_hex(digest: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for &byte in digest {
        out.push(HEX[usize::from(byte >> 4)] as char);
        out.push(HEX[usize::from(byte & 0x0f)] as char);
    }
    out
}

/// Returns `true` when `raw` is a 64-character lowercase hexadecimal SHA-256 string.
#[must_use]
pub fn is_valid_sha256_hex(raw: &str) -> bool {
    raw.len() == 64 && raw.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Bounded LRU cache of verified story films keyed by SHA-256 hex digest.
pub struct StoryFilmCache {
    root: PathBuf,
    max_bytes: u64,
    max_files: usize,
    tick: u64,
    last_used: HashMap<String, u64>,
}

impl StoryFilmCache {
    /// Creates a cache rooted at `<horizon_root>/story-films` with the default
    /// 500 MiB and 200-file limits.
    #[must_use]
    pub fn under_horizon_root(horizon_root: &Path) -> Self {
        Self::with_limits(
            horizon_root.join(STORY_FILMS_DIR_NAME),
            DEFAULT_STORY_FILM_CACHE_MAX_BYTES,
            DEFAULT_STORY_FILM_CACHE_MAX_FILES,
        )
    }

    /// Creates a cache rooted directly at `root` with explicit size and count limits.
    #[must_use]
    pub fn with_limits(root: PathBuf, max_bytes: u64, max_files: usize) -> Self {
        Self {
            root,
            max_bytes,
            max_files: max_files.max(1),
            tick: 0,
            last_used: HashMap::new(),
        }
    }

    /// Root folder of this cache.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Ensures the cache folder exists as a real directory with mode `0700`.
    ///
    /// # Errors
    /// Returns [`StoryFilmCacheError`] if the path is a symlink, not a
    /// directory, or cannot be created.
    pub fn ensure_dir(&self) -> Result<(), StoryFilmCacheError> {
        ensure_private_dir(&self.root)
    }

    /// Creates a new `0600` temporary file inside the cache folder for streaming
    /// a download before verification and atomic rename.
    ///
    /// # Errors
    /// Returns [`StoryFilmCacheError`] if the cache folder is unsafe or the
    /// temporary file cannot be created.
    pub fn begin_temp_file(&self) -> Result<(PathBuf, File), StoryFilmCacheError> {
        self.ensure_dir()?;
        let temp_path = self.root.join(format!("{TEMP_FILE_PREFIX}{}", Uuid::new_v4().simple()));
        let file = create_private_file(&temp_path)?;
        Ok((temp_path, file))
    }

    /// Deletes the temporary files that nothing wrote to during `min_age`. A home that stops in the middle of a
    /// download leaves its file behind.
    pub fn remove_abandoned_temp_files(&self, min_age: Duration) {
        let Ok(entries) = fs::read_dir(&self.root) else {
            return;
        };
        for entry in entries.flatten() {
            let is_temp = entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(TEMP_FILE_PREFIX));
            let is_old = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .is_ok_and(|modified| modified.elapsed().is_ok_and(|age| age >= min_age));
            if is_temp && is_old {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    /// Atomically moves `temp_path` into `<root>/<sha256_hex>` with mode `0600`
    /// and evicts the longest-unused entries if either cache limit is exceeded.
    ///
    /// # Errors
    /// Returns [`StoryFilmCacheError`] if `sha256_hex` is invalid or I/O fails.
    pub fn commit_temp_file(&mut self, temp_path: &Path, sha256_hex: &str) -> Result<(), StoryFilmCacheError> {
        if !is_valid_sha256_hex(sha256_hex) {
            let _ = fs::remove_file(temp_path);
            return Err(StoryFilmCacheError::InvalidHash);
        }
        self.ensure_dir()?;
        let dest = self.root.join(sha256_hex);
        if let Ok(meta) = fs::symlink_metadata(&dest)
            && (meta.file_type().is_symlink() || !meta.file_type().is_file())
        {
            let _ = fs::remove_file(temp_path);
            return Err(StoryFilmCacheError::UnsafePath("cache entry must be a regular file"));
        }
        if let Err(err) = set_unix_mode(temp_path, 0o600) {
            let _ = fs::remove_file(temp_path);
            return Err(StoryFilmCacheError::Io(err));
        }
        if let Err(err) = fs::rename(temp_path, &dest) {
            let _ = fs::remove_file(temp_path);
            return Err(StoryFilmCacheError::Io(err));
        }
        self.touch_entry(sha256_hex);
        self.evict_over_limit(Some(sha256_hex))?;
        Ok(())
    }

    /// Writes `bytes` atomically under `sha256_hex` via a temporary file and rename.
    ///
    /// # Errors
    /// Returns [`StoryFilmCacheError`] if `sha256_hex` is invalid or I/O fails.
    pub fn put_bytes(&mut self, sha256_hex: &str, bytes: &[u8]) -> Result<(), StoryFilmCacheError> {
        if !is_valid_sha256_hex(sha256_hex) {
            return Err(StoryFilmCacheError::InvalidHash);
        }
        let (temp_path, mut file) = self.begin_temp_file()?;
        if let Err(err) = file.write_all(bytes).and_then(|()| file.flush()) {
            let _ = fs::remove_file(&temp_path);
            return Err(StoryFilmCacheError::Io(err));
        }
        drop(file);
        self.commit_temp_file(&temp_path, sha256_hex)
    }

    /// Reads up to `max_len` bytes starting at `offset` from the cached entry
    /// `sha256_hex`, returning `(chunk, total_file_bytes)` or `Ok(None)` if the
    /// file does not exist (for example after cache deletion or eviction).
    ///
    /// # Errors
    /// Returns [`StoryFilmCacheError`] if `sha256_hex` is invalid or reading fails.
    pub fn read_chunk(
        &mut self,
        sha256_hex: &str,
        offset: u64,
        max_len: usize,
    ) -> Result<Option<(Vec<u8>, u64)>, StoryFilmCacheError> {
        if !is_valid_sha256_hex(sha256_hex) {
            return Err(StoryFilmCacheError::InvalidHash);
        }
        let path = self.root.join(sha256_hex);
        let mut file = match open_regular_nofollow(&path) {
            Ok(file) => file,
            Err(err) if err.kind() == ErrorKind::NotFound => {
                self.last_used.remove(sha256_hex);
                return Ok(None);
            }
            Err(err) => return Err(StoryFilmCacheError::Io(err)),
        };
        let meta = file.metadata()?;
        if !meta.file_type().is_file() {
            return Err(StoryFilmCacheError::UnsafePath("cache entry is not a regular file"));
        }
        let total = meta.len();
        if offset >= total {
            self.touch_entry(sha256_hex);
            return Ok(Some((Vec::new(), total)));
        }
        file.seek(SeekFrom::Start(offset))?;
        let remaining = usize::try_from(total - offset).unwrap_or(max_len);
        let to_read = max_len.min(remaining);
        let mut buf = vec![0u8; to_read];
        file.read_exact(&mut buf)?;
        self.touch_entry(sha256_hex);
        Ok(Some((buf, total)))
    }

    /// Enforces `max_bytes` and `max_files`, deleting the longest-unused cached
    /// entries first (never deleting `keep_hex`).
    ///
    /// # Errors
    /// Returns [`StoryFilmCacheError`] if reading the cache directory fails.
    pub fn evict_over_limit(&mut self, keep_hex: Option<&str>) -> Result<(), StoryFilmCacheError> {
        let entries_iter = match fs::read_dir(&self.root) {
            Ok(iter) => iter,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(StoryFilmCacheError::Io(err)),
        };
        let mut entries = Vec::new();
        let mut total_bytes = 0u64;
        for item in entries_iter {
            let Ok(entry) = item else { continue };
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else { continue };
            if !is_valid_sha256_hex(name_str) {
                continue;
            }
            let Ok(meta) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.file_type().is_file() {
                continue;
            }
            let size = meta.len();
            let mtime_ms = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
            let mem_tick = self.last_used.get(name_str).copied();
            total_bytes = total_bytes.saturating_add(size);
            entries.push((name_str.to_owned(), entry.path(), size, mem_tick, mtime_ms));
        }

        if entries.len() <= self.max_files && total_bytes <= self.max_bytes {
            return Ok(());
        }

        // Longest unused goes first: entries without an in-memory touch sort before
        // touched ones by mtime, and touched ones sort by monotonic tick ascending.
        entries.sort_by(|a, b| match (a.3, b.3) {
            (Some(ta), Some(tb)) => ta.cmp(&tb).then_with(|| a.0.cmp(&b.0)),
            (None, Some(_)) => std::cmp::Ordering::Less,
            (Some(_), None) => std::cmp::Ordering::Greater,
            (None, None) => a.4.cmp(&b.4).then_with(|| a.0.cmp(&b.0)),
        });

        let mut remaining_files = entries.len();
        for (name, path, size, _, _) in entries {
            if remaining_files <= self.max_files && total_bytes <= self.max_bytes {
                break;
            }
            if keep_hex == Some(name.as_str()) {
                continue;
            }
            if fs::remove_file(&path).is_ok() {
                self.last_used.remove(&name);
                remaining_files = remaining_files.saturating_sub(1);
                total_bytes = total_bytes.saturating_sub(size);
            }
        }
        Ok(())
    }

    fn touch_entry(&mut self, sha256_hex: &str) {
        self.tick = self.tick.saturating_add(1);
        self.last_used.insert(sha256_hex.to_owned(), self.tick);
        let _ = touch_mtime(&self.root.join(sha256_hex));
    }
}

/// Creates `root` with mode `0700`. A parent can be a symbolic link, because a user can keep the Horizon home on a
/// different disk, but `root` itself cannot.
fn ensure_private_dir(root: &Path) -> Result<(), StoryFilmCacheError> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    if let Err(error) = fs::symlink_metadata(root) {
        if error.kind() != ErrorKind::NotFound {
            return Err(StoryFilmCacheError::Io(error));
        }
        builder.create(root)?;
    }
    if !fs::symlink_metadata(root)?.file_type().is_dir() {
        return Err(StoryFilmCacheError::UnsafePath("cache folder must be a real directory"));
    }
    set_unix_mode(root, 0o700)?;
    Ok(())
}

fn create_private_file(path: &Path) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    opts.open(path)
}

fn open_regular_nofollow(path: &Path) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    opts.open(path)
}

fn touch_mtime(path: &Path) -> io::Result<()> {
    let file = OpenOptions::new().write(true).open(path)?;
    file.set_modified(SystemTime::now())
}

#[cfg(unix)]
fn set_unix_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_unix_mode(_path: &Path, _mode: u32) -> io::Result<()> {
    Ok(())
}

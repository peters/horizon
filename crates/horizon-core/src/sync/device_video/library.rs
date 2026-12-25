use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, SystemTime};

use bzip2::read::BzDecoder;
use openh264::OpenH264API;
use sha2::{Digest, Sha256};
use thiserror::Error;

/// `OpenH264` prebuilt library version supported by the pinned `openh264` crate.
pub const OPENH264_LIBRARY_VERSION: &str = "2.7.0";
/// Host serving the vendor prebuilt `OpenH264` archives over HTTPS with no redirects.
pub const OPENH264_VENDOR_HOST: &str = "ciscobinary.openh264.org";
/// Base HTTPS URL for vendor prebuilt `OpenH264` archives.
const OPENH264_BASE_URL: &str = "https://ciscobinary.openh264.org/";
/// Subfolder under `horizon_root` where verified `OpenH264` libraries are stored.
const CODEC_SUBDIR: &str = "codecs/openh264";
/// Maximum downloaded `.bz2` archive size (2 MiB; published archives are under 700 KiB).
pub const MAX_ARCHIVE_BYTES: usize = 2 * 1024 * 1024;
/// Maximum decompressed shared library size (4 MiB; published libraries are under 2 MiB).
pub const MAX_LIBRARY_BYTES: usize = 4 * 1024 * 1024;
/// Global timeout for one vendor archive download.
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(30);
/// Maximum number of verified library entries retained in the process-wide metadata cache.
const MAX_VERIFIED_LIBRARY_CACHE_ENTRIES: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
struct VerifiedLibraryStamp {
    canonical_path: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    expected_sha256: &'static str,
}

struct CachedLibraryEntry {
    stamp: VerifiedLibraryStamp,
    /// Keeps one verified `OpenH264API` handle resident while the file stamp matches so
    /// closing the last encoder or decoder does not unload and re-relocate the shared library
    /// on the next key frame or encoder restart.
    resident_api: Option<OpenH264API>,
}

static VERIFIED_LIBRARY_CACHE: OnceLock<Mutex<Vec<CachedLibraryEntry>>> = OnceLock::new();

fn verified_library_cache() -> &'static Mutex<Vec<CachedLibraryEntry>> {
    VERIFIED_LIBRARY_CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

fn inspect_library_stamp(
    path: &Path,
    entry: &PinnedOpenH264Library,
) -> Result<VerifiedLibraryStamp, OpenH264LibraryError> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(OpenH264LibraryError::UnsafePath(path.to_path_buf()));
    }
    if meta.len() > MAX_LIBRARY_BYTES as u64 {
        let _ = fs::remove_file(path);
        return Err(OpenH264LibraryError::LibraryTooLarge {
            limit: MAX_LIBRARY_BYTES,
        });
    }
    let canonical_path = fs::canonicalize(path)?;
    #[cfg(unix)]
    let (dev, ino) = {
        use std::os::unix::fs::MetadataExt as _;
        (meta.dev(), meta.ino())
    };
    Ok(VerifiedLibraryStamp {
        canonical_path,
        len: meta.len(),
        modified: meta.modified().ok(),
        #[cfg(unix)]
        dev,
        #[cfg(unix)]
        ino,
        expected_sha256: entry.library_sha256,
    })
}

fn cache_has_verified_stamp(stamp: &VerifiedLibraryStamp) -> bool {
    if stamp.modified.is_none() {
        return false;
    }
    let guard = verified_library_cache().lock().unwrap_or_else(PoisonError::into_inner);
    guard.iter().any(|item| item.stamp == *stamp)
}

fn record_verified_stamp(stamp: VerifiedLibraryStamp, resident_api: Option<OpenH264API>) {
    if stamp.modified.is_none() {
        return;
    }
    let mut guard = verified_library_cache().lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(existing) = guard
        .iter_mut()
        .find(|item| item.stamp.canonical_path == stamp.canonical_path)
    {
        if existing.stamp != stamp {
            existing.stamp = stamp;
            existing.resident_api = resident_api;
        } else if existing.resident_api.is_none() && resident_api.is_some() {
            existing.resident_api = resident_api;
        }
        return;
    }
    if guard.len() >= MAX_VERIFIED_LIBRARY_CACHE_ENTRIES {
        guard.remove(0);
    }
    guard.push(CachedLibraryEntry { stamp, resident_api });
}

fn evict_verified_path(canonical_path: &Path) {
    let mut guard = verified_library_cache().lock().unwrap_or_else(PoisonError::into_inner);
    guard.retain(|item| item.stamp.canonical_path != canonical_path);
}

/// Verify `path` against `entry`, reusing a cached verification when the canonical path,
/// file length, modification time, inode identity (Unix), and pinned digest are unchanged.
///
/// Returns `(stamp, cache_hit)`.
fn verify_library_file_cached(
    path: &Path,
    entry: &PinnedOpenH264Library,
) -> Result<(VerifiedLibraryStamp, bool), OpenH264LibraryError> {
    let stamp = inspect_library_stamp(path, entry)?;
    if cache_has_verified_stamp(&stamp) {
        return Ok((stamp, true));
    }
    if let Err(err) = verify_library_file(path, entry) {
        evict_verified_path(&stamp.canonical_path);
        return Err(err);
    }
    // Re-inspect after reading to guard against an in-place change during hashing.
    let verified_stamp = inspect_library_stamp(path, entry)?;
    if verified_stamp == stamp {
        record_verified_stamp(verified_stamp.clone(), None);
    }
    Ok((verified_stamp, false))
}

/// Pinned metadata and SHA-256 digests for one vendor prebuilt `OpenH264` library.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PinnedOpenH264Library {
    pub os: &'static str,
    pub arch: &'static str,
    pub version: &'static str,
    pub file_name: &'static str,
    pub archive_name: &'static str,
    pub archive_sha256: &'static str,
    pub library_sha256: &'static str,
}

impl PinnedOpenH264Library {
    #[must_use]
    pub fn download_url(&self) -> String {
        format!("{OPENH264_BASE_URL}{}", self.archive_name)
    }

    #[must_use]
    pub fn install_path(&self, horizon_root: &Path) -> PathBuf {
        horizon_root.join(CODEC_SUBDIR).join(self.file_name)
    }
}

/// Pinned table of supported vendor `OpenH264` 2.7.0 libraries.
///
/// Both the `.bz2` archive SHA-256 and the decompressed library SHA-256 are verified before any
/// file is written or loaded. The decompressed hashes match the vendor `.signed.sha256.txt`
/// digests and `openh264-sys2` 0.9.10 `hashes-2.7.0.txt`.
pub const PINNED_LIBRARIES: &[PinnedOpenH264Library] = &[
    PinnedOpenH264Library {
        os: "linux",
        arch: "x86_64",
        version: OPENH264_LIBRARY_VERSION,
        file_name: "libopenh264-2.7.0-linux64.8.so",
        archive_name: "libopenh264-2.7.0-linux64.8.so.bz2",
        archive_sha256: "44ad0dd2c5af2bac84d26f89f2eb4e268708b8739323d15d33837f7221ce4980",
        library_sha256: "1522f873a482923c5ec018a4415e1866898197528828c50f90fd300c94620df3",
    },
    PinnedOpenH264Library {
        os: "linux",
        arch: "aarch64",
        version: OPENH264_LIBRARY_VERSION,
        file_name: "libopenh264-2.7.0-linux-arm64.8.so",
        archive_name: "libopenh264-2.7.0-linux-arm64.8.so.bz2",
        archive_sha256: "74c7a1d02003d80daf2b4bc7bbb02f73e5548debd4c158b495e1f83d80ebd136",
        library_sha256: "9ac664b0154fd0868491c2a904397b8a05779874c0603b8b1f16ad15de1ffd82",
    },
    PinnedOpenH264Library {
        os: "macos",
        arch: "aarch64",
        version: OPENH264_LIBRARY_VERSION,
        file_name: "libopenh264-2.7.0-mac-arm64.dylib",
        archive_name: "libopenh264-2.7.0-mac-arm64.dylib.bz2",
        archive_sha256: "c9f2338359093a3e0628e01717be373c6948994a6070a706d303f052013e2b5f",
        library_sha256: "2e1ae3cd10c08328ca03a1f304fd2a1a2a7e5658c6d5a8582101a963f7995ef0",
    },
    PinnedOpenH264Library {
        os: "macos",
        arch: "x86_64",
        version: OPENH264_LIBRARY_VERSION,
        file_name: "libopenh264-2.7.0-mac-x64.dylib",
        archive_name: "libopenh264-2.7.0-mac-x64.dylib.bz2",
        archive_sha256: "ad0da308841f532c14eaf6aee7c2284761862c834561ad2b7af1bfaae13b9130",
        library_sha256: "31d38bcbe9348e9b44ca38dd08fa1e2af79ffce6521276449ef05e3cd39136f4",
    },
];

/// Typed failure while locating, downloading, verifying, or loading the prebuilt `OpenH264` library.
#[derive(Debug, Error)]
pub enum OpenH264LibraryError {
    #[error("no pinned OpenH264 library for target {os}/{arch}")]
    UnsupportedTarget { os: &'static str, arch: &'static str },
    #[error("Horizon home directory is not configured for library storage")]
    MissingHorizonRoot,
    #[error("refused symlink or non-regular path: {0}")]
    UnsafePath(PathBuf),
    #[error("download failed: {0}")]
    Download(String),
    #[error("downloaded archive exceeded {limit} bytes")]
    ArchiveTooLarge { limit: usize },
    #[error("downloaded archive SHA-256 mismatch: expected {expected}, got {actual}")]
    ArchiveHashMismatch { expected: String, actual: String },
    #[error("decompression failed: {0}")]
    Decompress(String),
    #[error("decompressed library exceeded {limit} bytes")]
    LibraryTooLarge { limit: usize },
    #[error("library SHA-256 mismatch for {path}: expected {expected}, got {actual}")]
    LibraryHashMismatch {
        path: PathBuf,
        expected: String,
        actual: String,
    },
    #[error("failed to load OpenH264 library: {0}")]
    LoadFailed(String),
    #[error("filesystem error: {0}")]
    Io(#[from] io::Error),
}

/// Lifecycle state of the home-side `OpenH264` runtime library, readable by settings UI and CLI.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum DeviceVideoLibraryState {
    #[default]
    Disabled,
    Idle,
    Downloading,
    Ready {
        version: &'static str,
        path: PathBuf,
    },
    UnsupportedTarget,
    Failed(String),
}

/// Return the pinned entry for `(os, arch)`, if supported.
#[must_use]
pub fn pinned_library_for(os: &str, arch: &str) -> Option<&'static PinnedOpenH264Library> {
    PINNED_LIBRARIES
        .iter()
        .find(|entry| entry.os == os && entry.arch == arch)
}

/// Return the pinned entry for the current compile target.
#[must_use]
pub fn current_target_library() -> Option<&'static PinnedOpenH264Library> {
    pinned_library_for(std::env::consts::OS, std::env::consts::ARCH)
}

/// Verify an existing library file against its pinned SHA-256 before loading.
///
/// Refuses symlinks, non-regular files, and oversized files. If the file exists as a regular file
/// with a mismatched hash, deletes the file before returning [`OpenH264LibraryError::LibraryHashMismatch`].
///
/// # Errors
/// Returns [`OpenH264LibraryError`] on missing file, unsafe path, oversized file, I/O error, or hash mismatch.
pub fn verify_library_file(path: &Path, entry: &PinnedOpenH264Library) -> Result<(), OpenH264LibraryError> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(OpenH264LibraryError::UnsafePath(path.to_path_buf()));
    }
    if meta.len() > MAX_LIBRARY_BYTES as u64 {
        let _ = fs::remove_file(path);
        return Err(OpenH264LibraryError::LibraryTooLarge {
            limit: MAX_LIBRARY_BYTES,
        });
    }
    let bytes = read_bounded(File::open(path)?, MAX_LIBRARY_BYTES).map_err(|err| {
        if matches!(err, BoundedReadError::TooLarge) {
            let _ = fs::remove_file(path);
            OpenH264LibraryError::LibraryTooLarge {
                limit: MAX_LIBRARY_BYTES,
            }
        } else {
            OpenH264LibraryError::Io(err.into_io())
        }
    })?;
    let actual = sha256_hex(&bytes);
    if actual != entry.library_sha256 {
        let _ = fs::remove_file(path);
        return Err(OpenH264LibraryError::LibraryHashMismatch {
            path: path.to_path_buf(),
            expected: entry.library_sha256.to_string(),
            actual,
        });
    }
    Ok(())
}

/// Verify the file SHA-256 (caching verification by canonical path and file metadata) and open
/// it through `openh264`'s safe `from_blob_path` loader.
///
/// # Errors
/// Returns [`OpenH264LibraryError`] if verification fails (removing a mismatched file) or loading fails.
pub fn load_verified_api(path: &Path, entry: &PinnedOpenH264Library) -> Result<OpenH264API, OpenH264LibraryError> {
    let (stamp, cache_hit) = verify_library_file_cached(path, entry)?;
    match OpenH264API::from_blob_path(path) {
        Ok(api) => Ok(api),
        Err(err) => {
            evict_verified_path(&stamp.canonical_path);
            if cache_hit {
                // Guard against a same-length, same-mtime overwrite: re-verify so a mismatched
                // file is still removed and reported as `LibraryHashMismatch`.
                verify_library_file(path, entry)?;
            }
            Err(OpenH264LibraryError::LoadFailed(err.to_string()))
        }
    }
}

fn load_and_pin_verified_api(path: &Path, entry: &PinnedOpenH264Library) -> Result<(), OpenH264LibraryError> {
    let api = load_verified_api(path, entry)?;
    if let Ok(stamp) = inspect_library_stamp(path, entry) {
        record_verified_stamp(stamp, Some(api));
    }
    Ok(())
}

/// Ensure the pinned library for the current target is present, verified, and loadable under `horizon_root`.
///
/// If a valid cached copy already exists, performs zero network traffic. Otherwise downloads the
/// pinned `.bz2` archive over HTTPS with no redirects, verifies both hashes, writes atomically
/// with mode `0600` inside a `0700` folder, and verifies that it loads.
///
/// # Errors
/// Returns [`OpenH264LibraryError`] on unsupported target, network failure, hash mismatch, or load failure.
pub fn ensure_current_target_library(horizon_root: &Path) -> Result<PathBuf, OpenH264LibraryError> {
    let entry = current_target_library().ok_or(OpenH264LibraryError::UnsupportedTarget {
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
    })?;
    ensure_library_installed(horizon_root, entry)
}

/// Ensure `entry` is present and verified under `horizon_root`, downloading over HTTPS if absent.
///
/// # Errors
/// Returns [`OpenH264LibraryError`] on network, decompression, verification, filesystem, or load failure.
pub fn ensure_library_installed(
    horizon_root: &Path,
    entry: &PinnedOpenH264Library,
) -> Result<PathBuf, OpenH264LibraryError> {
    let dest = entry.install_path(horizon_root);
    if dest.exists() {
        match load_and_pin_verified_api(&dest, entry) {
            Ok(()) => return Ok(dest),
            Err(OpenH264LibraryError::LibraryHashMismatch { .. } | OpenH264LibraryError::LibraryTooLarge { .. }) => {
                tracing::warn!(
                    path = %dest.display(),
                    "removed cached OpenH264 library that failed verification; fetching fresh copy"
                );
            }
            Err(err) => return Err(err),
        }
    }
    let archive_bytes = fetch_pinned_archive(entry)?;
    install_verified_archive(horizon_root, entry, &archive_bytes)?;
    load_and_pin_verified_api(&dest, entry)?;
    Ok(dest)
}

/// Verify archive SHA-256, decompress with size cap, verify library SHA-256, and install atomically.
///
/// # Errors
/// Returns [`OpenH264LibraryError`] on hash mismatch, size limit violation, decompression failure, or I/O error.
pub fn install_verified_archive(
    horizon_root: &Path,
    entry: &PinnedOpenH264Library,
    archive_bytes: &[u8],
) -> Result<PathBuf, OpenH264LibraryError> {
    if archive_bytes.len() > MAX_ARCHIVE_BYTES {
        return Err(OpenH264LibraryError::ArchiveTooLarge {
            limit: MAX_ARCHIVE_BYTES,
        });
    }
    let archive_sha = sha256_hex(archive_bytes);
    if archive_sha != entry.archive_sha256 {
        return Err(OpenH264LibraryError::ArchiveHashMismatch {
            expected: entry.archive_sha256.to_string(),
            actual: archive_sha,
        });
    }
    let decoder = BzDecoder::new(archive_bytes);
    let lib_bytes = read_bounded(decoder, MAX_LIBRARY_BYTES).map_err(|err| match err {
        BoundedReadError::TooLarge => OpenH264LibraryError::LibraryTooLarge {
            limit: MAX_LIBRARY_BYTES,
        },
        BoundedReadError::Io(io_err) => OpenH264LibraryError::Decompress(io_err.to_string()),
    })?;
    let lib_sha = sha256_hex(&lib_bytes);
    if lib_sha != entry.library_sha256 {
        return Err(OpenH264LibraryError::LibraryHashMismatch {
            path: entry.install_path(horizon_root),
            expected: entry.library_sha256.to_string(),
            actual: lib_sha,
        });
    }
    write_library_atomically(horizon_root, entry, &lib_bytes)
}

fn fetch_pinned_archive(entry: &PinnedOpenH264Library) -> Result<Vec<u8>, OpenH264LibraryError> {
    let url = entry.download_url();
    let config = ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(FETCH_TIMEOUT))
        .build();
    let agent: ureq::Agent = config.into();
    let mut response = agent
        .get(&url)
        .call()
        .map_err(|err| OpenH264LibraryError::Download(err.to_string()))?;
    let reader = response.body_mut().as_reader();
    read_bounded(reader, MAX_ARCHIVE_BYTES).map_err(|err| match err {
        BoundedReadError::TooLarge => OpenH264LibraryError::ArchiveTooLarge {
            limit: MAX_ARCHIVE_BYTES,
        },
        BoundedReadError::Io(io_err) => OpenH264LibraryError::Download(io_err.to_string()),
    })
}

fn write_library_atomically(
    horizon_root: &Path,
    entry: &PinnedOpenH264Library,
    lib_bytes: &[u8],
) -> Result<PathBuf, OpenH264LibraryError> {
    let dir = horizon_root.join(CODEC_SUBDIR);
    ensure_private_dir(&dir)?;
    let dest = dir.join(entry.file_name);
    if let Ok(meta) = fs::symlink_metadata(&dest)
        && meta.file_type().is_symlink()
    {
        return Err(OpenH264LibraryError::UnsafePath(dest));
    }
    let tmp = dir.join(format!(".{}.tmp-{}", entry.file_name, std::process::id()));
    let _ = fs::remove_file(&tmp);
    let mut file = create_private_file(&tmp)?;
    if let Err(err) = file.write_all(lib_bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(&tmp);
        return Err(OpenH264LibraryError::Io(err));
    }
    drop(file);
    if let Err(err) = fs::rename(&tmp, &dest) {
        let _ = fs::remove_file(&tmp);
        return Err(OpenH264LibraryError::Io(err));
    }
    Ok(dest)
}

fn ensure_private_dir(dir: &Path) -> Result<(), OpenH264LibraryError> {
    if let Ok(meta) = fs::symlink_metadata(dir)
        && (meta.file_type().is_symlink() || !meta.file_type().is_dir())
    {
        return Err(OpenH264LibraryError::UnsafePath(dir.to_path_buf()));
    }
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn create_private_file(path: &Path) -> Result<File, OpenH264LibraryError> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    Ok(opts.open(path)?)
}

enum BoundedReadError {
    TooLarge,
    Io(io::Error),
}

impl BoundedReadError {
    fn into_io(self) -> io::Error {
        match self {
            Self::TooLarge => io::Error::new(io::ErrorKind::InvalidData, "input exceeded byte cap"),
            Self::Io(err) => err,
        }
    }
}

fn read_bounded(mut reader: impl Read, max_bytes: usize) -> Result<Vec<u8>, BoundedReadError> {
    let mut out = Vec::new();
    let limit = u64::try_from(max_bytes).unwrap_or(u64::MAX).saturating_add(1);
    reader
        .by_ref()
        .take(limit)
        .read_to_end(&mut out)
        .map_err(BoundedReadError::Io)?;
    if out.len() > max_bytes {
        return Err(BoundedReadError::TooLarge);
    }
    Ok(out)
}

#[must_use]
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

type WakeCallback = Arc<dyn Fn() + Send + Sync>;

/// Off-UI-thread, on-demand manager for the prebuilt `OpenH264` library.
///
/// Performs zero I/O or network work at startup. Starts at most one background worker thread
/// (`horizon-openh264-fetch`) the first time H.264 is requested while enabled.
pub struct DeviceVideoLibraryManager {
    horizon_root: Option<PathBuf>,
    allow_h264: bool,
    state: Arc<Mutex<DeviceVideoLibraryState>>,
    fetch_started: AtomicBool,
    wake: Option<WakeCallback>,
}

impl Default for DeviceVideoLibraryManager {
    fn default() -> Self {
        Self::new(None, false, None)
    }
}

impl DeviceVideoLibraryManager {
    #[must_use]
    pub fn new(horizon_root: Option<PathBuf>, allow_h264: bool, wake: Option<WakeCallback>) -> Self {
        let initial = if !allow_h264 {
            DeviceVideoLibraryState::Disabled
        } else if current_target_library().is_none() {
            DeviceVideoLibraryState::UnsupportedTarget
        } else {
            DeviceVideoLibraryState::Idle
        };
        Self {
            horizon_root,
            allow_h264,
            state: Arc::new(Mutex::new(initial)),
            fetch_started: AtomicBool::new(false),
            wake,
        }
    }

    /// Inspect the current library state without cloning any `PathBuf` or error `String`.
    pub(crate) fn with_state<R>(&self, read: impl FnOnce(&DeviceVideoLibraryState) -> R) -> R {
        let guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        read(&guard)
    }

    #[must_use]
    pub fn state(&self) -> DeviceVideoLibraryState {
        self.with_state(Clone::clone)
    }

    #[must_use]
    pub fn is_ready(&self) -> bool {
        self.with_state(|state| matches!(state, DeviceVideoLibraryState::Ready { .. }))
    }

    #[must_use]
    pub fn ready_path(&self) -> Option<PathBuf> {
        match self.state() {
            DeviceVideoLibraryState::Ready { path, .. } => Some(path),
            _ => None,
        }
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn ready_for_test(wake: Option<WakeCallback>) -> Self {
        Self {
            horizon_root: None,
            allow_h264: true,
            state: Arc::new(Mutex::new(DeviceVideoLibraryState::Ready {
                version: OPENH264_LIBRARY_VERSION,
                path: PathBuf::from("test-openh264"),
            })),
            fetch_started: AtomicBool::new(true),
            wake,
        }
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_state_for_test(state: DeviceVideoLibraryState) -> Self {
        Self {
            horizon_root: None,
            allow_h264: !matches!(state, DeviceVideoLibraryState::Disabled),
            state: Arc::new(Mutex::new(state)),
            fetch_started: AtomicBool::new(true),
            wake: None,
        }
    }

    /// Record that the loaded library cannot encode, so the home sends JPEG until it starts again.
    pub fn mark_failed(&self, reason: &str) {
        if !self.allow_h264 {
            return;
        }
        tracing::warn!(
            reason,
            "OpenH264 runtime library stopped; synced device panels use JPEG"
        );
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = DeviceVideoLibraryState::Failed(reason.to_owned());
    }

    /// Trigger background locate/fetch/verify once when H.264 is first wanted.
    ///
    /// Never blocks the caller. Returns the verified path if already ready, or `None` while
    /// downloading, disabled, unsupported, or failed.
    pub fn request_ready(&self) -> Option<PathBuf> {
        if !self.allow_h264 {
            return None;
        }
        if let Some(path) = self.ready_path() {
            return Some(path);
        }
        if self.fetch_started.swap(true, Ordering::AcqRel) {
            return None;
        }
        let Some(entry) = current_target_library() else {
            *self.state.lock().unwrap_or_else(PoisonError::into_inner) = DeviceVideoLibraryState::UnsupportedTarget;
            return None;
        };
        let Some(root) = self.horizon_root.clone() else {
            let msg = OpenH264LibraryError::MissingHorizonRoot.to_string();
            tracing::debug!("{msg}; keeping JPEG for synced device panels");
            *self.state.lock().unwrap_or_else(PoisonError::into_inner) = DeviceVideoLibraryState::Failed(msg);
            return None;
        };
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = DeviceVideoLibraryState::Downloading;
        let state = Arc::clone(&self.state);
        let wake = self.wake.clone();
        let spawn = std::thread::Builder::new()
            .name("horizon-openh264-fetch".into())
            .spawn(move || {
                match ensure_library_installed(&root, entry) {
                    Ok(path) => {
                        tracing::info!(
                            version = entry.version,
                            path = %path.display(),
                            "OpenH264 runtime library verified and ready for synced device panels"
                        );
                        *state.lock().unwrap_or_else(PoisonError::into_inner) = DeviceVideoLibraryState::Ready {
                            version: entry.version,
                            path,
                        };
                    }
                    Err(err) => {
                        tracing::warn!(
                            version = entry.version,
                            error = %err,
                            "OpenH264 runtime library unavailable; falling back to JPEG for synced device panels"
                        );
                        *state.lock().unwrap_or_else(PoisonError::into_inner) =
                            DeviceVideoLibraryState::Failed(err.to_string());
                    }
                }
                if let Some(cb) = wake {
                    cb();
                }
            });
        if let Err(err) = spawn {
            let msg = format!("failed to spawn OpenH264 fetch worker: {err}");
            tracing::warn!("{msg}");
            *self.state.lock().unwrap_or_else(PoisonError::into_inner) = DeviceVideoLibraryState::Failed(msg);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_64_lower_hex(value: &str) -> bool {
        value.len() == 64 && value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    }

    #[test]
    fn pinned_library_table_covers_all_four_targets_with_both_hashes() {
        let required = [
            ("linux", "x86_64"),
            ("linux", "aarch64"),
            ("macos", "aarch64"),
            ("macos", "x86_64"),
        ];
        assert_eq!(PINNED_LIBRARIES.len(), required.len());
        for (os, arch) in required {
            let entry = pinned_library_for(os, arch).expect("pinned entry");
            assert_eq!(entry.version, OPENH264_LIBRARY_VERSION);
            assert!(!entry.file_name.is_empty());
            assert_eq!(entry.archive_name, format!("{}.bz2", entry.file_name));
            assert!(entry.download_url().starts_with("https://ciscobinary.openh264.org/"));
            assert!(is_64_lower_hex(entry.archive_sha256), "bad archive sha for {os}/{arch}");
            assert!(is_64_lower_hex(entry.library_sha256), "bad library sha for {os}/{arch}");
            assert_ne!(entry.archive_sha256, entry.library_sha256);
        }
    }

    #[test]
    fn verify_library_file_rejects_wrong_hash_and_removes_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let entry = &PINNED_LIBRARIES[0];
        let fake_path = dir.path().join(entry.file_name);
        fs::write(&fake_path, b"not a valid openh264 binary").expect("write fake file");
        assert!(fake_path.exists());

        let err = verify_library_file(&fake_path, entry).expect_err("wrong hash must fail");
        assert!(matches!(err, OpenH264LibraryError::LibraryHashMismatch { .. }));
        assert!(!fake_path.exists(), "mismatched file must be deleted");
    }

    #[test]
    fn verify_library_file_accepts_matching_hash_without_network() {
        let dir = tempfile::tempdir().expect("tempdir");
        let payload = b"synthetic library payload for verification test";
        let expected_sha: &'static str = Box::leak(sha256_hex(payload).into_boxed_str());
        let entry = PinnedOpenH264Library {
            os: "linux",
            arch: "x86_64",
            version: "test",
            file_name: "libtest.so",
            archive_name: "libtest.so.bz2",
            archive_sha256: expected_sha,
            library_sha256: expected_sha,
        };
        let path = dir.path().join(entry.file_name);
        fs::write(&path, payload).expect("write payload");
        assert!(verify_library_file(&path, &entry).is_ok());
        assert!(path.exists());
    }

    #[test]
    fn manager_stays_idle_or_disabled_at_start_without_starting_fetch() {
        let disabled = DeviceVideoLibraryManager::new(None, false, None);
        assert_eq!(disabled.state(), DeviceVideoLibraryState::Disabled);
        assert!(disabled.request_ready().is_none());
        assert_eq!(disabled.state(), DeviceVideoLibraryState::Disabled);

        let idle = DeviceVideoLibraryManager::new(None, true, None);
        if current_target_library().is_some() {
            assert_eq!(idle.state(), DeviceVideoLibraryState::Idle);
        }
        assert!(!idle.is_ready());
    }

    #[test]
    fn mark_failed_stops_h264_and_a_disabled_manager_stays_disabled() {
        let manager = DeviceVideoLibraryManager::new(None, true, None);
        manager.mark_failed("encoder stopped");
        assert_eq!(
            manager.state(),
            DeviceVideoLibraryState::Failed("encoder stopped".into())
        );
        assert!(manager.ready_path().is_none());

        let disabled = DeviceVideoLibraryManager::new(None, false, None);
        disabled.mark_failed("encoder stopped");
        assert_eq!(disabled.state(), DeviceVideoLibraryState::Disabled);
    }

    #[test]
    fn cached_verification_hits_on_unchanged_file_and_invalidates_on_change_or_symlink() {
        let dir = tempfile::tempdir().expect("tempdir");
        let payload = b"synthetic library payload for cached verification test";
        let expected_sha: &'static str = Box::leak(sha256_hex(payload).into_boxed_str());
        let other_sha: &'static str = Box::leak(sha256_hex(b"different payload").into_boxed_str());
        let entry = PinnedOpenH264Library {
            os: "linux",
            arch: "x86_64",
            version: "test",
            file_name: "libcached-test.so",
            archive_name: "libcached-test.so.bz2",
            archive_sha256: expected_sha,
            library_sha256: expected_sha,
        };
        let path = dir.path().join(entry.file_name);
        fs::write(&path, payload).expect("write payload");

        // First verification hashes the file and populates the cache.
        let (stamp1, hit1) = verify_library_file_cached(&path, &entry).expect("first verify");
        assert!(!hit1, "first verification must hash from disk");

        // Second verification on the unchanged file reuses the cached verification.
        let (stamp2, hit2) = verify_library_file_cached(&path, &entry).expect("second verify");
        assert!(hit2, "unchanged file must hit verification cache");
        assert_eq!(stamp1, stamp2);

        // Changing expected SHA misses cache, detects mismatch, and deletes the file.
        let wrong_entry = PinnedOpenH264Library {
            library_sha256: other_sha,
            ..entry
        };
        let err = verify_library_file_cached(&path, &wrong_entry).expect_err("different sha must fail");
        assert!(matches!(err, OpenH264LibraryError::LibraryHashMismatch { .. }));
        assert!(!path.exists(), "mismatched file must be deleted");

        // Rewriting a modified file at the same path misses cache and fails verification.
        fs::write(&path, b"tampered contents with different length").expect("write tampered");
        let err = verify_library_file_cached(&path, &entry).expect_err("tampered file must fail");
        assert!(matches!(err, OpenH264LibraryError::LibraryHashMismatch { .. }));
        assert!(!path.exists(), "tampered file must be deleted");

        // Symlinks are always refused even if the target was cached.
        #[cfg(unix)]
        {
            let target = dir.path().join("target.so");
            fs::write(&target, payload).expect("write target");
            let (_, target_hit) = verify_library_file_cached(&target, &entry).expect("verify target");
            assert!(!target_hit);
            let link = dir.path().join("link.so");
            std::os::unix::fs::symlink(&target, &link).expect("symlink");
            let err = verify_library_file_cached(&link, &entry).expect_err("symlink must be refused");
            assert!(matches!(err, OpenH264LibraryError::UnsafePath(_)));
            evict_verified_path(&fs::canonicalize(&target).expect("canonical"));
        }
    }

    #[test]
    fn install_refuses_an_archive_with_a_wrong_hash_and_writes_no_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let entry = &PINNED_LIBRARIES[0];
        let err = install_verified_archive(dir.path(), entry, b"not the pinned archive").expect_err("wrong hash");
        assert!(matches!(err, OpenH264LibraryError::ArchiveHashMismatch { .. }));
        assert!(!entry.install_path(dir.path()).exists());
        assert!(!dir.path().join(CODEC_SUBDIR).exists());
    }

    #[test]
    #[ignore = "downloads the vendor library"]
    fn real_library_downloads_verifies_and_loads_for_this_target() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = ensure_current_target_library(dir.path()).expect("download, verify and load");
        let entry = current_target_library().expect("supported target");
        verify_library_file(&path, entry).expect("cached file matches the pin");
        // The second call uses the verified file and no network.
        assert_eq!(ensure_current_target_library(dir.path()).expect("cached"), path);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(fs::metadata(&path).expect("meta").permissions().mode() & 0o777, 0o600);
        }
    }
}

//! The folders that hold uploaded panel files, and the rules that empty them.
//!
//! An uploaded file is a temporary file. The home deletes only files with the names that it writes itself, through
//! an open handle of the folder. It never follows a link and never deletes a folder that it did not empty.

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::{CStr, OsStr, OsString};
use std::fmt::Write as _;
use std::fs::File;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use horizon_sync_protocol::{PanelFileDiscardOutcome, PanelFileOutcome, validate_sync_id};
use rustix::fs::{
    AtFlags, CWD, Dir, FileType, Mode, OFlags, fstat, fstatvfs, mkdirat, openat, readlinkat, statat, unlinkat,
};
use rustix::io::Errno;
use rustix::process::getuid;
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use super::{DIRECTORY, open_directory};

/// The upload folder of earlier versions, below the home folder. The home writes no new file there.
pub(crate) const OLD_UPLOADS: &str = ".horizon-panel-files";
const CACHE_FOLDERS: [&str; 2] = ["horizon", "panel-files"];
const FOLDER_PREFIX: &str = "panel-";
const NODE_PREFIX: &str = "node-";
const PART_SUFFIX: &str = ".part";

/// The limits of one panel folder. The values are fixed for a home; tests use smaller values.
#[derive(Clone, Copy, Debug)]
pub(in crate::sync) struct UploadLimits {
    /// An upload older than this leaves the folder when a new upload arrives.
    pub max_age: Duration,
    /// The bytes of all entries of one panel folder.
    pub max_bytes: u64,
    /// Minimum free bytes that must remain on the cache filesystem after saving an upload.
    pub min_free_bytes: u64,
    /// The entries of one panel folder. A guard against a flood of small files.
    pub max_files: usize,
    /// A folder without a live panel leaves the home after this time.
    pub orphan_grace: Duration,
    /// The time between two examinations of the folders.
    pub check_every: Duration,
    /// The time between two age passes on all folders.
    pub age_pass_every: Duration,
}

impl Default for UploadLimits {
    fn default() -> Self {
        Self {
            max_age: Duration::from_hours(7 * 24),
            max_bytes: 4 * 1024 * 1024 * 1024,
            min_free_bytes: 1024 * 1024 * 1024,
            max_files: 1024,
            orphan_grace: Duration::from_mins(10),
            check_every: Duration::from_secs(30),
            age_pass_every: Duration::from_hours(6),
        }
    }
}

/// An unfinished file that no active upload is writing. Active uploads refresh `mtime` on each chunk.
const STALE_PART_AGE: Duration = Duration::from_hours(1);

/// The cache folder of the user: `XDG_CACHE_HOME` or `~/.cache`, and `~/Library/Caches` on macOS.
fn user_cache_dir(home: &Path, xdg_cache_home: Option<PathBuf>) -> PathBuf {
    if cfg!(target_os = "macos") {
        return home.join("Library").join("Caches");
    }
    xdg_cache_home
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".cache"))
}

/// The folder that holds one folder for each panel with uploads.
pub(crate) fn upload_root(home: &Path, xdg_cache_home: Option<PathBuf>) -> PathBuf {
    CACHE_FOLDERS
        .iter()
        .fold(user_cache_dir(home, xdg_cache_home), |p, s| p.join(s))
}

/// The folder name of one panel. The digest keeps case-sensitive wire identities distinct on case-insensitive
/// filesystems.
pub(crate) fn panel_folder(node: &str, panel: &str) -> Result<String, PanelFileOutcome> {
    validate_sync_id(node, "node")
        .and_then(|()| validate_sync_id(panel, "panel"))
        .map_err(|_| PanelFileOutcome::Refused)?;
    let mut folder = String::from(FOLDER_PREFIX);
    for byte in Sha256::digest(format!("{node}/{panel}")) {
        let _ = write!(folder, "{byte:02x}");
    }
    Ok(folder)
}

/// The folder name of one node. Two homes of the same user, for example a desktop and a test home, share the
/// cache folder, and each home removes panel folders only below its own node folder.
pub(crate) fn node_folder(node: &str) -> Result<String, PanelFileOutcome> {
    validate_sync_id(node, "node").map_err(|_| PanelFileOutcome::Refused)?;
    let mut folder = String::from(NODE_PREFIX);
    for byte in &Sha256::digest(node)[..16] {
        let _ = write!(folder, "{byte:02x}");
    }
    Ok(folder)
}

fn is_node_folder(name: &str) -> bool {
    name.strip_prefix(NODE_PREFIX)
        .is_some_and(|hex| hex.len() == 32 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn is_panel_folder(name: &str) -> bool {
    name.strip_prefix(FOLDER_PREFIX)
        .is_some_and(|hex| hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// `true` for the name of a complete upload: a generated UUID, with an optional 1..=10 ASCII alphanumeric suffix.
pub(crate) fn is_upload_name(name: &str) -> bool {
    match name.split_once('.') {
        None => name.len() == 36 && Uuid::try_parse(name).is_ok(),
        Some((id, ext)) => {
            id.len() == 36
                && Uuid::try_parse(id).is_ok()
                && (1..=10).contains(&ext.len())
                && ext.bytes().all(|b| b.is_ascii_alphanumeric())
        }
    }
}

fn is_part_name(name: &str) -> bool {
    name.strip_prefix('.')
        .and_then(|rest| rest.strip_suffix(PART_SUFFIX))
        .is_some_and(|id| id.len() == 36 && Uuid::try_parse(id).is_ok())
}

pub(super) fn part_name(id: Uuid) -> String {
    format!(".{id}{PART_SUFFIX}")
}

fn owned_directory(dir: &OwnedFd, private: bool) -> Result<(), Errno> {
    owned_directory_for_uid(dir, private, getuid().as_raw())
}

pub(crate) fn owned_directory_for_uid(dir: &OwnedFd, private: bool, expected_uid: u32) -> Result<(), Errno> {
    let stat = fstat(dir)?;
    let open_to_others = if private { 0o077 } else { 0o022 };
    if stat.st_uid != expected_uid || stat.st_mode & open_to_others != 0 {
        return Err(Errno::ACCESS);
    }
    Ok(())
}

fn child(parent: &OwnedFd, name: &str, private: bool) -> Result<OwnedFd, Errno> {
    match mkdirat(parent, name, Mode::RWXU) {
        Ok(()) | Err(Errno::EXIST) => {}
        Err(e) => return Err(e),
    }
    let dir = openat(parent, name, DIRECTORY, Mode::empty())?;
    owned_directory(&dir, private)?;
    Ok(dir)
}

/// Opened handle of one panel's verified private upload folder together with its
/// canonical path and the `(dev, ino)` identities of every opened directory along the chain.
pub(crate) struct OpenedPanelFolder {
    pub(crate) dir: File,
    pub(crate) canonical_path: PathBuf,
    pub(crate) ancestor_ids: Vec<(u64, u64)>,
}

/// The cache folder of the user that holds `root`.
fn cache_dir_of(root: &Path) -> Option<&Path> {
    root.parent().and_then(Path::parent).filter(|p| p.is_absolute())
}

fn open_step_dir(parent: &File, name: &OsStr, allow_search_only: bool) -> Result<File, Errno> {
    match openat(parent, name, DIRECTORY, Mode::empty()) {
        Ok(fd) => Ok(File::from(fd)),
        #[cfg(target_os = "linux")]
        Err(Errno::ACCESS) if allow_search_only => {
            openat(parent, name, DIRECTORY | OFlags::PATH, Mode::empty()).map(File::from)
        }
        Err(err) => {
            let _ = allow_search_only;
            Err(err)
        }
    }
}

fn open_directory_chain(path: &Path) -> Result<(File, Vec<(u64, u64)>), Errno> {
    if !path.is_absolute() {
        return Err(Errno::INVAL);
    }
    let mut dir = File::from(openat(CWD, "/", DIRECTORY, Mode::empty())?);
    let meta = dir.metadata().map_err(|_| Errno::IO)?;
    let mut ids = vec![(meta.dev(), meta.ino())];
    let parts: Vec<&OsStr> = path
        .components()
        .filter_map(|part| match part {
            Component::RootDir => None,
            Component::Normal(name) => Some(Ok(name)),
            _ => Some(Err(Errno::INVAL)),
        })
        .collect::<Result<_, _>>()?;
    for (idx, part) in parts.iter().enumerate() {
        let is_last = idx + 1 == parts.len();
        dir = open_step_dir(&dir, part, !is_last)?;
        let meta = dir.metadata().map_err(|_| Errno::IO)?;
        ids.push((meta.dev(), meta.ino()));
    }
    Ok((dir, ids))
}

enum PrefixPart {
    ParentDir,
    Normal(OsString),
}

fn push_prefix_parts(pending: &mut VecDeque<PrefixPart>, path: &Path) -> bool {
    const MAX_PREFIX_COMPONENTS: usize = 256;
    let mut added = Vec::new();
    for part in path.components() {
        match part {
            Component::RootDir | Component::CurDir => {}
            Component::ParentDir => added.push(PrefixPart::ParentDir),
            Component::Normal(name) => added.push(PrefixPart::Normal(name.to_os_string())),
            Component::Prefix(_) => return false,
        }
    }
    if pending.len().saturating_add(added.len()) > MAX_PREFIX_COMPONENTS {
        return false;
    }
    for part in added.into_iter().rev() {
        pending.push_front(part);
    }
    true
}

fn collect_prefix_dir_identities(path: &Path, ids: &mut Vec<(u64, u64)>) {
    const MAX_PREFIX_SYMLINK_HOPS: usize = 16;
    if !path.is_absolute() {
        return;
    }
    let Ok(slash) = openat(CWD, "/", DIRECTORY, Mode::empty()).map(File::from) else {
        return;
    };
    let mut stack = vec![slash];
    let mut pending = VecDeque::new();
    if !push_prefix_parts(&mut pending, path) {
        return;
    }
    let mut hops: usize = 0;

    while let Some(part) = pending.pop_front() {
        match part {
            PrefixPart::ParentDir => {
                if stack.len() > 1 {
                    stack.pop();
                }
            }
            PrefixPart::Normal(name) => {
                let Some(cur) = stack.last() else {
                    break;
                };
                let Ok(st) = statat(cur, name.as_os_str(), AtFlags::SYMLINK_NOFOLLOW) else {
                    break;
                };
                match FileType::from_raw_mode(st.st_mode) {
                    FileType::Symlink => {
                        if hops >= MAX_PREFIX_SYMLINK_HOPS {
                            break;
                        }
                        hops += 1;
                        let Ok(target) = readlinkat(cur, name.as_os_str(), Vec::new()) else {
                            break;
                        };
                        let target_path = Path::new(OsStr::from_bytes(target.as_bytes()));
                        if target_path.is_absolute() {
                            stack.truncate(1);
                        }
                        if !push_prefix_parts(&mut pending, target_path) {
                            break;
                        }
                    }
                    FileType::Directory => {
                        let allow_search_only = !pending.is_empty();
                        let Ok(next) = open_step_dir(cur, name.as_os_str(), allow_search_only) else {
                            break;
                        };
                        if let Ok(meta) = next.metadata() {
                            let id = (meta.dev(), meta.ino());
                            if !ids.contains(&id) {
                                ids.push(id);
                            }
                        }
                        stack.push(next);
                    }
                    _ => break,
                }
            }
        }
    }
}

/// Open the folder `root` when it exists. The path to the cache folder of the user can go through a link, for
/// example a home folder or a cache folder on a different disk. The two folders of Horizon below it cannot.
fn open_existing_root(root: &Path) -> Option<OwnedFd> {
    open_existing_upload_root(root).map(OwnedFd::from)
}

/// Open the current cache upload root (`<canon_cache>/horizon/panel-files`) when it exists,
/// without following links below the user cache folder.
pub(crate) fn open_existing_upload_root(root: &Path) -> Option<File> {
    let cache = cache_dir_of(root)?.canonicalize().ok()?;
    let (mut dir, _) = open_directory_chain(&cache).ok()?;
    for name in CACHE_FOLDERS {
        dir = File::from(openat(&dir, name, DIRECTORY, Mode::empty()).ok()?);
    }
    Some(dir)
}

/// Open the legacy upload root (`<canon_home>/.horizon-panel-files`) when it exists,
/// without following links below the user home folder.
pub(crate) fn open_existing_old_upload_root(home: &Path) -> Option<File> {
    let canon_home = home.canonicalize().ok()?;
    let (home_dir, _) = open_directory_chain(&canon_home).ok()?;
    openat(&home_dir, OLD_UPLOADS, DIRECTORY, Mode::empty())
        .ok()
        .map(File::from)
}

/// Open an existing panel folder below `root` without following any link below the user cache folder,
/// checking ownership against `expected_uid`. Returns the folder handle, its real path, and the
/// `(dev, ino)` identities of every opened directory along the chain.
pub(crate) fn open_existing_panel_folder_for_uid(
    root: &Path,
    folders: [&str; 2],
    expected_uid: u32,
) -> Result<OpenedPanelFolder, Errno> {
    let cache = cache_dir_of(root).ok_or(Errno::INVAL)?;
    let mut path = cache.canonicalize().map_err(|_| Errno::NOENT)?;
    let (mut dir, mut ancestor_ids) = open_directory_chain(&path)?;
    collect_prefix_dir_identities(cache, &mut ancestor_ids);
    let [node, panel] = folders;
    for (name, private) in [
        (CACHE_FOLDERS[0], false),
        (CACHE_FOLDERS[1], true),
        (node, true),
        (panel, true),
    ] {
        let fd = openat(&dir, name, DIRECTORY, Mode::empty())?;
        owned_directory_for_uid(&fd, private, expected_uid)?;
        dir = File::from(fd);
        let meta = dir.metadata().map_err(|_| Errno::IO)?;
        let id = (meta.dev(), meta.ino());
        if !ancestor_ids.contains(&id) {
            ancestor_ids.push(id);
        }
        path.push(name);
    }
    Ok(OpenedPanelFolder {
        dir,
        canonical_path: path,
        ancestor_ids,
    })
}

/// Open an existing panel folder below `root` without following any link below the user cache folder.
pub(super) fn open_existing_panel_folder(root: &Path, folders: [&str; 2]) -> Result<OwnedFd, Errno> {
    open_existing_panel_folder_for_uid(root, folders, getuid().as_raw()).map(|opened| OwnedFd::from(opened.dir))
}

/// The expected real path of `root` (`<canon_cache>/horizon/panel-files`), even before `root` exists.
fn expected_upload_root(root: &Path) -> Option<PathBuf> {
    let cache = cache_dir_of(root)?;
    let base = cache.canonicalize().unwrap_or_else(|_| cache.to_path_buf());
    Some(base.join(CACHE_FOLDERS[0]).join(CACHE_FOLDERS[1]))
}

/// The expected path of a panel folder below `root` when `root` has not been created yet.
pub(super) fn expected_panel_folder(root: &Path, folders: [&str; 2]) -> Option<PathBuf> {
    let [node, panel] = folders;
    Some(expected_upload_root(root)?.join(node).join(panel))
}

/// Open an existing panel folder of earlier versions below `home` without following links inside `home`,
/// checking ownership against `expected_uid`. Returns the folder handle, its real path, and the
/// `(dev, ino)` identities of every opened directory along the chain.
pub(crate) fn open_existing_old_panel_folder_for_uid(
    home: &Path,
    panel: &str,
    expected_uid: u32,
) -> Result<OpenedPanelFolder, Errno> {
    let mut path = home.canonicalize().map_err(|_| Errno::NOENT)?;
    let (mut dir, mut ancestor_ids) = open_directory_chain(&path)?;
    collect_prefix_dir_identities(home, &mut ancestor_ids);
    for name in [OLD_UPLOADS, panel] {
        let fd = openat(&dir, name, DIRECTORY, Mode::empty())?;
        owned_directory_for_uid(&fd, true, expected_uid)?;
        dir = File::from(fd);
        let meta = dir.metadata().map_err(|_| Errno::IO)?;
        let id = (meta.dev(), meta.ino());
        if !ancestor_ids.contains(&id) {
            ancestor_ids.push(id);
        }
        path.push(name);
    }
    Ok(OpenedPanelFolder {
        dir,
        canonical_path: path,
        ancestor_ids,
    })
}

/// Open an existing panel folder of earlier versions below `home` without following links inside `home`.
pub(super) fn open_existing_old_panel_folder(home: &Path, panel: &str) -> Result<OwnedFd, Errno> {
    open_existing_old_panel_folder_for_uid(home, panel, getuid().as_raw()).map(|opened| OwnedFd::from(opened.dir))
}

/// Remove one regular upload file of the home user inside an open panel folder handle.
pub(super) fn remove_upload_file(dir: &OwnedFd, name: &str) -> PanelFileDiscardOutcome {
    let stat = match statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => stat,
        Err(Errno::NOENT) => return PanelFileDiscardOutcome::NotFound,
        Err(_) => return PanelFileDiscardOutcome::Unavailable,
    };
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile || stat.st_uid != getuid().as_raw() {
        return PanelFileDiscardOutcome::Refused;
    }
    match unlinkat(dir, name, AtFlags::empty()) {
        Ok(()) => PanelFileDiscardOutcome::Deleted,
        Err(Errno::NOENT) => PanelFileDiscardOutcome::NotFound,
        Err(_) => PanelFileDiscardOutcome::Unavailable,
    }
}

/// Open the folder of one panel below `root` and make the missing folders: `folders` gives the node folder and
/// the panel folder. Returns the folder and its real path.
///
/// The `horizon` cache folder can be older than this function and can be open for reading. The `panel-files`
/// folder and the folders below it permit access only to the home user.
pub(super) fn open_panel_folder(root: &Path, folders: [&str; 2]) -> Result<(OwnedFd, PathBuf), Errno> {
    let cache = cache_dir_of(root).ok_or(Errno::INVAL)?;
    std::fs::create_dir_all(cache).map_err(|_| Errno::ACCESS)?;
    let mut path = cache.canonicalize().map_err(|_| Errno::ACCESS)?;
    let mut dir = open_directory(&path)?;
    let [node, panel] = folders;
    for (name, private) in [
        (CACHE_FOLDERS[0], false),
        (CACHE_FOLDERS[1], true),
        (node, true),
        (panel, true),
    ] {
        dir = child(&dir, name, private)?;
        path.push(name);
    }
    Ok((dir, path))
}

struct Entry {
    name: String,
    /// The size, the time of the last change and the kind, for a regular file of the home user.
    own_file: Option<(u64, SystemTime)>,
}

fn entries(dir: &OwnedFd) -> Result<Vec<Entry>, Errno> {
    let mut found = Vec::new();
    for entry in Dir::read_from(dir)? {
        let entry = entry?;
        let raw: &CStr = entry.file_name();
        if matches!(raw.to_bytes(), b"." | b"..") {
            continue;
        }
        let own_file = openat(
            dir,
            raw,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok()
        .and_then(|fd| File::from(fd).metadata().ok())
        .filter(|m| m.file_type().is_file() && m.uid() == getuid().as_raw())
        .and_then(|m| Some((m.len(), m.modified().ok()?)));
        found.push(Entry {
            name: raw.to_string_lossy().into_owned(),
            own_file,
        });
    }
    Ok(found)
}

/// What stays in a folder after a pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Usage {
    pub files: usize,
    pub bytes: u64,
}

/// Delete the files of the home in `dir` that `expired` selects by age. An entry that the home did not write stays
/// and counts.
fn remove_files(dir: &OwnedFd, now: SystemTime, expired: impl Fn(bool, Duration) -> bool) -> Result<Usage, Errno> {
    let mut usage = Usage::default();
    for entry in entries(dir)? {
        let part = is_part_name(&entry.name);
        if let Some((bytes, changed)) = entry.own_file
            && (part || is_upload_name(&entry.name))
        {
            let age = now.duration_since(changed).unwrap_or_default();
            if expired(part, age) && unlinkat(dir, entry.name.as_str(), AtFlags::empty()).is_ok() {
                continue;
            }
            usage.bytes = usage.bytes.saturating_add(bytes);
        } else if let Some((bytes, _)) = entry.own_file {
            usage.bytes = usage.bytes.saturating_add(bytes);
        }
        usage.files += 1;
    }
    Ok(usage)
}

/// Delete the uploads that are older than the age limit, and the unfinished files that no save can still write.
pub(super) fn remove_old_uploads(dir: &OwnedFd, now: SystemTime, max_age: Duration) -> Result<Usage, Errno> {
    remove_files(dir, now, |part, age| age > if part { STALE_PART_AGE } else { max_age })
}

/// Make the age pass, then say if a new file of `bytes` fits in the folder and leaves enough free disk space.
pub(super) fn make_room(
    dir: &OwnedFd,
    bytes: u64,
    now: SystemTime,
    limits: &UploadLimits,
    available_free_override: Option<u64>,
) -> Result<(), PanelFileOutcome> {
    let usage = remove_old_uploads(dir, now, limits.max_age).map_err(|_| PanelFileOutcome::Unavailable)?;
    if usage.files >= limits.max_files || usage.bytes.saturating_add(bytes) > limits.max_bytes {
        return Err(PanelFileOutcome::RateLimited);
    }
    let available = if let Some(avail) = available_free_override {
        avail
    } else {
        let stat = fstatvfs(dir).map_err(|_| PanelFileOutcome::Unavailable)?;
        stat.f_bavail.saturating_mul(stat.f_frsize)
    };
    if available < bytes.saturating_add(limits.min_free_bytes) {
        return Err(PanelFileOutcome::RateLimited);
    }
    Ok(())
}

/// Open one panel folder of `root` without a link, when the home user owns it.
fn panel_dir(root: &OwnedFd, name: &str) -> Option<OwnedFd> {
    let dir = openat(root, name, DIRECTORY, Mode::empty()).ok()?;
    (fstat(&dir).ok()?.st_uid == getuid().as_raw()).then_some(dir)
}

fn folders(root: &OwnedFd, is_ours: fn(&str) -> bool) -> Vec<String> {
    let Ok(dir) = Dir::read_from(root) else {
        return Vec::new();
    };
    dir.filter_map(Result::ok)
        .filter_map(|e| e.file_name().to_str().ok().map(str::to_owned))
        .filter(|name| is_ours(name))
        .collect()
}

fn panel_folders(root: &OwnedFd) -> Vec<String> {
    folders(root, is_panel_folder)
}

/// Remove the folder `name` when it is empty. A folder with an entry stays.
fn remove_empty(root: &OwnedFd, name: &str) {
    let _ = unlinkat(root, name, AtFlags::REMOVEDIR);
}

/// Keeps the upload folders in step with the live panels of the home.
#[derive(Default)]
pub(in crate::sync) struct UploadKeeper {
    orphan_since: HashMap<String, Instant>,
    checked: Option<Instant>,
    aged: Option<Instant>,
}

impl UploadKeeper {
    /// `true` when the time for the next examination came. The caller then gives the live panel folders to
    /// [`Self::keep`].
    pub(in crate::sync) fn is_due(&self, now: Instant, limits: &UploadLimits) -> bool {
        self.checked
            .is_none_or(|at| now.saturating_duration_since(at) >= limits.check_every)
    }

    /// Delete the uploads of each panel that left the home, and from time to time the uploads that are too old.
    ///
    /// A folder leaves the home only after its panel was absent from the catalog for the full grace time, so a
    /// catalog that is not complete for a moment deletes nothing. Only the panel folders below `node` can leave
    /// in this way: a different home of the same user owns the folders of its node. The age pass is correct for
    /// each home, so it runs on all node folders.
    pub(in crate::sync) fn keep(
        &mut self,
        root: &Path,
        node: &str,
        old_home_root: Option<&Path>,
        live: &HashSet<String>,
        now: Instant,
        limits: &UploadLimits,
    ) {
        self.checked = Some(now);
        let age_pass = self
            .aged
            .is_none_or(|at| now.saturating_duration_since(at) >= limits.age_pass_every);
        if age_pass {
            self.aged = Some(now);
        }
        let wall = SystemTime::now();
        let mut seen = HashSet::new();
        let nodes = open_existing_root(root);
        for node_name in nodes.iter().flat_map(|root| folders(root, is_node_folder)) {
            let Some(node_dir) = nodes.as_ref().and_then(|root| panel_dir(root, &node_name)) else {
                continue;
            };
            let own = node_name == node;
            for name in panel_folders(&node_dir) {
                let Some(dir) = panel_dir(&node_dir, &name) else {
                    continue;
                };
                if !own || live.contains(&name) {
                    if age_pass {
                        let _ = remove_old_uploads(&dir, wall, limits.max_age);
                    }
                    continue;
                }
                let since = *self.orphan_since.entry(name.clone()).or_insert(now);
                seen.insert(name.clone());
                if now.saturating_duration_since(since) >= limits.orphan_grace {
                    let _ = remove_files(&dir, wall, |_, _| true);
                    remove_empty(&node_dir, &name);
                }
            }
        }
        self.orphan_since.retain(|name, _| seen.contains(name));
        if age_pass && let Some(home) = old_home_root {
            age_out_old_root(home, wall, limits.max_age);
        }
    }
}

/// The folder of earlier versions gets no new file. Its uploads leave it by age, then the empty folders leave.
fn age_out_old_root(home: &Path, now: SystemTime, max_age: Duration) {
    // The path to the home folder can go through a link. The upload folder below it cannot.
    let Some(home) = home.canonicalize().ok().and_then(|p| open_directory(&p).ok()) else {
        return;
    };
    let Ok(root) = openat(&home, OLD_UPLOADS, DIRECTORY, Mode::empty()) else {
        return;
    };
    if owned_directory(&root, true).is_err() {
        return;
    }
    for name in panel_folders(&root) {
        if let Some(dir) = panel_dir(&root, &name)
            && remove_old_uploads(&dir, now, max_age).is_ok_and(|usage| usage.files == 0)
        {
            remove_empty(&root, &name);
        }
    }
    remove_empty(&home, OLD_UPLOADS);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    const DAY: Duration = Duration::from_hours(24);

    fn limits() -> UploadLimits {
        UploadLimits {
            orphan_grace: Duration::from_mins(10),
            ..UploadLimits::default()
        }
    }

    fn put(dir: &Path, name: &str, bytes: usize, age: Duration) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, vec![7u8; bytes]).expect("file");
        File::options()
            .write(true)
            .open(&path)
            .expect("open")
            .set_modified(SystemTime::now() - age)
            .expect("time");
        path
    }

    fn upload(dir: &Path, ext: &str, bytes: usize, age: Duration) -> PathBuf {
        put(dir, &format!("{}.{ext}", Uuid::new_v4()), bytes, age)
    }

    #[test]
    fn sync_upload_store_is_a_private_folder_in_the_cache_of_the_user() {
        let tmp = tempfile::tempdir().expect("root");
        let home = tmp.path().canonicalize().expect("home");
        let root = upload_root(&home, None);
        if cfg!(target_os = "macos") {
            assert_eq!(root, home.join("Library/Caches/horizon/panel-files"));
        } else {
            assert_eq!(root, home.join(".cache/horizon/panel-files"));
            assert_eq!(
                upload_root(&home, Some(home.join("xdg"))),
                home.join("xdg/horizon/panel-files")
            );
            // A relative value is not a cache folder.
            assert_eq!(upload_root(&home, Some("cache".into())), root);
        }

        // An older `horizon` cache folder that others can read is accepted. The two folders below it are private.
        fs::create_dir_all(root.parent().expect("horizon")).expect("cache");
        fs::set_permissions(root.parent().expect("horizon"), fs::Permissions::from_mode(0o755)).expect("mode");
        let node = node_folder("node").expect("node");
        let folder = panel_folder("node", "panel").expect("folder");
        let (_dir, path) = open_panel_folder(&root, [&node, &folder]).expect("panel folder");
        assert_eq!(path, root.join(&node).join(&folder));
        assert!(is_node_folder(&node) && node != node_folder("Node").expect("node"));
        for private in [&root, &root.join(&node), &path] {
            assert_eq!(fs::metadata(private).expect("stat").permissions().mode() & 0o777, 0o700);
        }
        assert_ne!(folder, panel_folder("node", "Panel").expect("folder"));
        assert!(is_panel_folder(&folder) && !is_panel_folder("panel-1"));

        // A panel folder that others can enter, or a link in its place, is refused.
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("mode");
        assert!(open_panel_folder(&root, [&node, &folder]).is_err());
        let other = panel_folder("node", "other").expect("folder");
        symlink(&home, root.join(&node).join(&other)).expect("link");
        assert!(open_panel_folder(&root, [&node, &other]).is_err());
    }

    #[test]
    fn sync_upload_store_deletes_only_old_files_of_the_home() {
        let tmp = tempfile::tempdir().expect("root");
        let dir = tmp.path().canonicalize().expect("dir");
        let fresh = upload(&dir, "png", 10, DAY);
        let old = upload(&dir, "pdf", 20, 8 * DAY);
        let foreign = put(&dir, "notes.png", 30, 30 * DAY);
        let writing = put(&dir, &part_name(Uuid::new_v4()), 40, Duration::from_secs(5));
        let stale = put(&dir, &part_name(Uuid::new_v4()), 50, 2 * STALE_PART_AGE);
        fs::create_dir(dir.join("folder")).expect("folder");
        let linked = dir.join(format!("{}.png", Uuid::new_v4()));
        symlink(&fresh, &linked).expect("link");

        let fd = open_directory(&dir).expect("open");
        let usage = remove_old_uploads(&fd, SystemTime::now(), 7 * DAY).expect("pass");
        assert!(fresh.exists() && foreign.exists() && writing.exists() && linked.is_symlink());
        assert!(!old.exists() && !stale.exists());
        // The entries that stay count: two files of the home, one foreign file, one folder and one link.
        assert_eq!(usage, Usage { files: 5, bytes: 80 });

        // The size limit and the count limit refuse a new file. They delete no file that is not too old.
        let now = SystemTime::now();
        let room = |bytes, max_bytes, max_files| {
            make_room(
                &fd,
                bytes,
                now,
                &UploadLimits {
                    max_bytes,
                    max_files,
                    min_free_bytes: 0,
                    ..limits()
                },
                None,
            )
        };
        assert_eq!(room(20, 100, 6), Ok(()));
        assert_eq!(room(21, 100, 6), Err(PanelFileOutcome::RateLimited));
        assert_eq!(room(1, 100, 5), Err(PanelFileOutcome::RateLimited));
        assert!(fresh.exists() && foreign.exists());
    }

    #[test]
    fn sync_upload_store_removes_the_folder_of_a_panel_that_left_the_home() {
        let tmp = tempfile::tempdir().expect("root");
        let home = tmp.path().canonicalize().expect("home");
        let root = upload_root(&home, None);
        let node = node_folder("node").expect("node");
        let folder_of = |node_id: &str, panel| {
            let name = panel_folder(node_id, panel).expect("folder");
            let node = node_folder(node_id).expect("node");
            let (_fd, path) = open_panel_folder(&root, [&node, &name]).expect("open");
            (name, path)
        };
        let folder = |panel| folder_of("node", panel);
        // A different home of the same user keeps its folders: only its old uploads leave.
        let (_, other_home_dir) = folder_of("other-node", "live");
        let other_kept = upload(&other_home_dir, "png", 1, DAY);
        let other_old = upload(&other_home_dir, "png", 1, 8 * DAY);
        let (live_name, live_dir) = folder("live");
        let (closed_name, closed_dir) = folder("closed");
        let (_, mixed_dir) = folder("mixed");
        let kept = upload(&live_dir, "png", 1, DAY);
        let old = upload(&live_dir, "png", 1, 8 * DAY);
        upload(&closed_dir, "png", 1, DAY);
        put(&closed_dir, &part_name(Uuid::new_v4()), 1, Duration::ZERO);
        upload(&mixed_dir, "png", 1, DAY);
        let foreign = put(&mixed_dir, "keep.txt", 1, DAY);
        let stray = root.join("not-a-panel");
        fs::create_dir(&stray).expect("stray");

        let live = HashSet::from([live_name]);
        let limits = limits();
        let start = Instant::now();
        let mut keeper = UploadKeeper::default();
        assert!(keeper.is_due(start, &limits));
        keeper.keep(&root, &node, None, &live, start, &limits);
        assert!(!keeper.is_due(start + Duration::from_secs(1), &limits));
        // The first examination makes the age pass on a live folder and starts the grace time of the others.
        assert!(kept.exists() && !old.exists() && closed_dir.exists());

        // A panel that comes back in the grace time keeps its folder, and the time starts again.
        let mut both = live.clone();
        both.insert(closed_name);
        keeper.keep(&root, &node, None, &both, start + Duration::from_mins(5), &limits);
        keeper.keep(&root, &node, None, &live, start + Duration::from_secs(700), &limits);
        assert_eq!(fs::read_dir(&closed_dir).expect("dir").count(), 2);
        // A folder with a file that the home did not write stays, without the uploads.
        assert!(foreign.exists() && fs::read_dir(&mixed_dir).expect("dir").count() == 1);

        keeper.keep(&root, &node, None, &live, start + Duration::from_secs(1400), &limits);
        assert!(!closed_dir.exists());
        assert!(foreign.exists() && stray.exists() && kept.exists());
        assert!(other_kept.exists() && !other_old.exists());
    }

    #[test]
    fn sync_upload_store_keeps_the_folders_of_a_home_behind_a_link() {
        let tmp = tempfile::tempdir().expect("root");
        let real = tmp.path().canonicalize().expect("root").join("disk");
        fs::create_dir(&real).expect("disk");
        let home = tmp.path().join("home");
        symlink(&real, &home).expect("home link");
        // The cache folder of the user is a link too, as on a computer that keeps it on a different disk.
        fs::create_dir(real.join("cache-disk")).expect("cache disk");
        let root = upload_root(&home, None);
        let cache = root.parent().and_then(Path::parent).expect("cache folder");
        fs::create_dir_all(cache.parent().expect("parent")).expect("parent of the cache folder");
        symlink(real.join("cache-disk"), cache).expect("cache link");

        let node = node_folder("node").expect("node");
        let closed = panel_folder("node", "closed").expect("folder");
        let (_fd, closed_dir) = open_panel_folder(&root, [&node, &closed]).expect("open");
        upload(&closed_dir, "png", 1, DAY);
        let old_dir = home.join(OLD_UPLOADS).join(&closed);
        fs::create_dir_all(&old_dir).expect("old folder");
        for private in [home.join(OLD_UPLOADS), old_dir.clone()] {
            fs::set_permissions(private, fs::Permissions::from_mode(0o700)).expect("mode");
        }
        upload(&old_dir, "png", 1, 9 * DAY);

        let limits = limits();
        let mut keeper = UploadKeeper::default();
        let start = Instant::now();
        keeper.keep(&root, &node, Some(&home), &HashSet::new(), start, &limits);
        assert!(closed_dir.exists() && !home.join(OLD_UPLOADS).exists());
        keeper.keep(
            &root,
            &node,
            Some(&home),
            &HashSet::new(),
            start + limits.orphan_grace,
            &limits,
        );
        assert!(!closed_dir.exists());

        // A link in the place of a folder of Horizon is not followed.
        fs::remove_dir_all(real.join("cache-disk/horizon")).expect("remove");
        let elsewhere = real.join("elsewhere");
        let elsewhere_root = upload_root(&elsewhere, None);
        let (_fd, moved) = open_panel_folder(&elsewhere_root, [&node, &closed]).expect("open");
        upload(&moved, "png", 1, DAY);
        symlink(
            elsewhere_root.parent().expect("horizon"),
            real.join("cache-disk/horizon"),
        )
        .expect("horizon link");
        let mut keeper = UploadKeeper::default();
        keeper.keep(&root, &node, None, &HashSet::new(), start, &limits);
        keeper.keep(
            &root,
            &node,
            None,
            &HashSet::new(),
            start + limits.orphan_grace,
            &limits,
        );
        assert_eq!(fs::read_dir(&moved).expect("dir").count(), 1);
    }

    #[test]
    fn sync_upload_store_empties_the_folder_of_earlier_versions_by_age() {
        let tmp = tempfile::tempdir().expect("root");
        let home = tmp.path().canonicalize().expect("home");
        let old_root = home.join(OLD_UPLOADS);
        let panel = |name: &str| {
            let dir = old_root.join(panel_folder("node", name).expect("folder"));
            fs::create_dir_all(&dir).expect("dir");
            for private in [&old_root, &dir] {
                fs::set_permissions(private, fs::Permissions::from_mode(0o700)).expect("mode");
            }
            dir
        };
        let aged = panel("aged");
        upload(&aged, "png", 1, 9 * DAY);
        let recent = panel("recent");
        let young = upload(&recent, "png", 1, DAY);
        upload(&recent, "pdf", 1, 9 * DAY);
        let root = upload_root(&home, None);

        let limits = limits();
        let mut keeper = UploadKeeper::default();
        let start = Instant::now();
        keeper.keep(&root, "node-0", Some(&home), &HashSet::new(), start, &limits);
        // A file that an agent can still name stays for its seven days.
        assert!(!aged.exists() && young.exists());
        assert_eq!(fs::read_dir(&recent).expect("dir").count(), 1);

        // The next age pass comes after its interval. The folder leaves the home with its last file.
        fs::remove_file(&young).expect("remove");
        keeper.keep(
            &root,
            "node-0",
            Some(&home),
            &HashSet::new(),
            start + Duration::from_mins(1),
            &limits,
        );
        assert!(old_root.exists());
        keeper.keep(
            &root,
            "node-0",
            Some(&home),
            &HashSet::new(),
            start + limits.age_pass_every,
            &limits,
        );
        assert!(!old_root.exists());
    }
}

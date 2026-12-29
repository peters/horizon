//! Copies of the pictures that the agent of a panel sent.
//!
//! An agent often moves or deletes a picture after it sent the picture. The conversation names only
//! the path, so the picture was then lost for each reader. Horizon keeps a copy in a private cache
//! folder for each panel. The original always comes first: [`open_kept_picture`] is only for a path
//! that has no file.

mod keeper;

use std::ffi::OsStr;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

use horizon_conversation::{AssetRef, EmbedKind, embed_kind_for_path};
use rustix::fs::{AtFlags, FileType, Mode, OFlags, fstatvfs, mkdirat, openat, renameat, statat, unlinkat};
use rustix::io::Errno;
use rustix::process::getuid;
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use super::resolve::open_resolved_asset_with_home;
use super::upload::{PanelUploadScope, open_private_leaf};
use super::{ConversationAssetRoots, MAX_CONVERSATION_ASSET_BYTES, OpenedAsset};
use crate::picture::probe_dimensions_from_opened_file;
use crate::sync::panel_upload::{DIRECTORY, open_directory, owned_directory_for_uid};
use crate::sync::refused_canonical_path_group;

pub use keeper::SentPictureKeeper;
#[cfg(test)]
pub(super) use keeper::{KeepLimits, clean};

const HORIZON_FOLDER: &str = "horizon";
const KEPT_FOLDER: &str = "sent-pictures";
const PANEL_PREFIX: &str = "panel-";
const PART_PREFIX: &str = "part-";

/// The folder of all copies. It is beside the folder of the panel uploads in the cache of the user.
pub(super) fn kept_root(upload_root: &Path) -> PathBuf {
    upload_root.with_file_name(KEPT_FOLDER)
}

/// The result of one try to keep a picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum KeepOutcome {
    Written(u64),
    /// The copy is as new as the original.
    Unchanged,
    /// The value is the reason for the log. It never holds a path.
    Skipped(&'static str),
}

fn hex_digest(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn panel_folder_name(panel_id: &str) -> String {
    format!("{PANEL_PREFIX}{}", hex_digest(panel_id.as_bytes()))
}

/// The name of the copy of `path`, or `None` when no copy can exist for such a path.
fn copy_name(path: &Path) -> Option<String> {
    let plain = path.is_absolute() && !path.components().any(|part| part == Component::ParentDir);
    if !plain || embed_kind_for_path(path.to_str()?) != EmbedKind::Image {
        return None;
    }
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    // The components leave out each `.` and each double separator.
    let path: PathBuf = path.components().collect();
    Some(format!("{}.{extension}", hex_digest(path.as_os_str().as_bytes())))
}

fn is_digest(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn is_panel_folder(name: &str) -> bool {
    name.strip_prefix(PANEL_PREFIX).is_some_and(is_digest)
}

fn is_copy_name(name: &str) -> bool {
    name.split_once('.').is_some_and(|(digest, _)| is_digest(digest))
}

fn is_part_name(name: &str) -> bool {
    name.strip_prefix(PART_PREFIX)
        .is_some_and(|id| Uuid::try_parse(id).is_ok())
}

/// Open the folder of all copies, or a panel folder in it, without a link below the cache folder.
///
/// Only the user can have access to the folders of the copies.
fn open_folder(root: &Path, panel: Option<&str>, create: bool, uid: u32) -> Result<(OwnedFd, PathBuf), Errno> {
    let cache = root.parent().and_then(Path::parent).ok_or(Errno::INVAL)?;
    if create {
        std::fs::create_dir_all(cache).map_err(|_| Errno::ACCESS)?;
    }
    let mut path = cache.canonicalize().map_err(|_| Errno::NOENT)?;
    let mut dir = open_directory(&path)?;
    let steps = [(HORIZON_FOLDER, false), (KEPT_FOLDER, true)];
    for (name, private) in steps.into_iter().chain(panel.map(|name| (name, true))) {
        if create {
            match mkdirat(&dir, name, Mode::RWXU) {
                Ok(()) | Err(Errno::EXIST) => {}
                Err(error) => return Err(error),
            }
        }
        dir = openat(&dir, name, DIRECTORY, Mode::empty())?;
        owned_directory_for_uid(&dir, private, uid)?;
        path.push(name);
    }
    Ok((dir, path))
}

/// Open the folder of all copies to compare its identity, when it exists.
pub(super) fn open_existing_kept_root(root: &Path) -> Option<File> {
    open_folder(root, None, false, getuid().as_raw())
        .ok()
        .map(|(dir, _)| File::from(dir))
}

/// Open the copy that the panel of `scope` has of the picture `path`.
pub(super) fn open_kept_picture(path: &Path, scope: &PanelUploadScope, max_bytes: u64) -> Option<OpenedAsset> {
    let name = copy_name(path)?;
    let root = kept_root(scope.upload_root()?);
    let panel = panel_folder_name(scope.panel_id());
    let (dir, folder) = open_folder(&root, Some(&panel), false, scope.expected_uid()).ok()?;
    open_private_leaf(
        &File::from(dir),
        &folder,
        OsStr::new(&name),
        scope.expected_uid(),
        max_bytes,
        None,
    )
    .ok()
}

/// Keep a copy of the picture `path` for one panel.
///
/// The path comes from the session log. The file must pass the rules for a file that the agent sent,
/// and the refuse list of the home applies to it.
pub(super) fn keep_copy(
    root: &Path,
    home: Option<&Path>,
    panel_id: &str,
    path: &Path,
    min_free_bytes: u64,
) -> KeepOutcome {
    let (Some(name), Some(text)) = (copy_name(path), path.to_str()) else {
        return KeepOutcome::Skipped("not_a_picture_path");
    };
    let asset = AssetRef::new(text);
    let roots = ConversationAssetRoots {
        agent_sent_files: vec![asset.clone()],
        ..ConversationAssetRoots::default()
    };
    let Ok(OpenedAsset { resolved, file, .. }) = open_resolved_asset_with_home(&asset, &roots, home, None) else {
        return KeepOutcome::Skipped("not_opened");
    };
    if refused_canonical_path_group(&resolved.canonical_path, home).is_some() {
        return KeepOutcome::Skipped("refused_place");
    }
    let uid = getuid().as_raw();
    let Some(meta) = file.metadata().ok().filter(|meta| meta.uid() == uid) else {
        return KeepOutcome::Skipped("not_owned_by_user");
    };
    let Ok((dir, _)) = open_folder(root, Some(&panel_folder_name(panel_id)), true, uid) else {
        return KeepOutcome::Skipped("no_private_folder");
    };
    if is_current(&dir, &name, &meta) {
        return KeepOutcome::Unchanged;
    }
    let is_picture = file
        .try_clone()
        .is_ok_and(|probe| probe_dimensions_from_opened_file(probe, MAX_CONVERSATION_ASSET_BYTES).is_ok());
    if !is_picture {
        return KeepOutcome::Skipped("not_a_picture");
    }
    let free = fstatvfs(&dir).map_or(0, |stat| stat.f_bavail.saturating_mul(stat.f_frsize));
    if free < meta.len().saturating_add(min_free_bytes) {
        return KeepOutcome::Skipped("disk_almost_full");
    }
    write_copy(&dir, &name, file).map_or(KeepOutcome::Skipped("not_written"), KeepOutcome::Written)
}

fn is_current(dir: &OwnedFd, name: &str, original: &std::fs::Metadata) -> bool {
    let Ok(copy) = openat(
        dir,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    ) else {
        return false;
    };
    let Ok(copy) = File::from(copy).metadata() else {
        return false;
    };
    let (Ok(copied), Ok(changed)) = (copy.modified(), original.modified()) else {
        return false;
    };
    copy.is_file() && copy.len() == original.len() && copied >= changed
}

/// Write beside the copy and then rename, so a reader never meets a part of a picture.
fn write_copy(dir: &OwnedFd, name: &str, mut original: File) -> std::io::Result<u64> {
    // The probe moved the shared position of the handle.
    original.seek(SeekFrom::Start(0))?;
    let part = format!("{PART_PREFIX}{}", Uuid::new_v4());
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut target = File::from(openat(dir, part.as_str(), flags, Mode::RUSR | Mode::WUSR)?);
    let written = std::io::copy(&mut original.take(MAX_CONVERSATION_ASSET_BYTES + 1), &mut target).and_then(|bytes| {
        if bytes > MAX_CONVERSATION_ASSET_BYTES {
            return Err(std::io::ErrorKind::FileTooLarge.into());
        }
        renameat(dir, part.as_str(), dir, name)?;
        Ok(bytes)
    });
    if written.is_err() {
        let _ = unlinkat(dir, part.as_str(), AtFlags::empty());
    }
    written
}

/// One file of a panel folder, as the cleanup sees it.
struct KeptFile {
    panel: String,
    name: String,
    bytes: u64,
    written: SystemTime,
}

fn stat_kept(dir: &OwnedFd, panel: &str, name: &str) -> Option<KeptFile> {
    let stat = statat(dir, name, AtFlags::SYMLINK_NOFOLLOW).ok()?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return None;
    }
    let seconds = u64::try_from(stat.st_mtime).ok()?;
    Some(KeptFile {
        panel: panel.to_owned(),
        name: name.to_owned(),
        bytes: u64::try_from(stat.st_size).ok()?,
        written: SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(seconds),
    })
}

mod store;

use std::collections::HashMap;
use std::fs::File;
use std::io::Write as _;
use std::os::fd::OwnedFd;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use horizon_sync_protocol::{
    PanelFileChunk, PanelFileDiscard, PanelFileDiscardOutcome, PanelFileDiscardReply, PanelFileOutcome,
    PanelFileUploadReply, PanelUploadProgress, discard_reply, is_allowed_panel_file_media_type, upload_reply,
    validate_panel_file_path,
};
use rustix::fs::{AtFlags, CWD, Mode, OFlags, linkat, openat, unlinkat};
use rustix::io::Errno;
use uuid::Uuid;

pub(crate) use self::store::{
    OLD_UPLOADS, OpenedPanelFolder, is_upload_name, node_folder, open_existing_old_panel_folder_for_uid,
    open_existing_old_upload_root, open_existing_panel_folder_for_uid, open_existing_upload_root,
    owned_directory_for_uid, panel_folder, upload_root,
};
pub(super) use self::store::{UploadKeeper, UploadLimits};
use self::store::{
    expected_panel_folder, make_room, open_existing_old_panel_folder, open_existing_panel_folder, open_panel_folder,
    part_name, remove_upload_file,
};

pub(crate) const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const MAX_PENDING: usize = 16;
const MAX_PENDING_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const MAX_EXTENSION_LEN: usize = 10;

struct Pending {
    node: String,
    panel: String,
    progress: PanelUploadProgress,
    dir: OwnedFd,
    tmp_name: String,
    final_name: String,
    returned_path: String,
    file: File,
    committed: bool,
    updated: Instant,
}

impl Drop for Pending {
    fn drop(&mut self) {
        if !self.committed {
            let _ = unlinkat(&self.dir, self.tmp_name.as_str(), AtFlags::empty());
        }
    }
}

/// Build the generated file name for a saved upload.
///
/// Uses the lowercased extension of the original file name when it is 1 to 10 ASCII letters or digits,
/// else no extension. When an older away client omits `file_name`, falls back to the image/PDF media type.
pub(super) fn saved_file_name(id: Uuid, file_name: &str, media_type: &str) -> String {
    let ext = if !file_name.is_empty() {
        let base = file_name.rsplit(['/', '\\']).next().unwrap_or(file_name);
        Path::new(base)
            .extension()
            .and_then(|e| e.to_str())
            .filter(|e| (1..=MAX_EXTENSION_LEN).contains(&e.len()) && e.bytes().all(|b| b.is_ascii_alphanumeric()))
            .map(str::to_ascii_lowercase)
    } else if is_allowed_panel_file_media_type(media_type) {
        media_type.split_once('/').map(|(_, e)| e.to_ascii_lowercase())
    } else {
        None
    };
    match ext {
        Some(ext) => format!("{id}.{ext}"),
        None => id.to_string(),
    }
}

#[derive(Default)]
pub(super) struct PanelUploads {
    pending: HashMap<u64, Pending>,
}

impl PanelUploads {
    pub(super) fn clear(&mut self) {
        self.pending.clear();
    }

    pub(super) fn sweep(&mut self, now: Instant, timeout: Duration) {
        self.pending
            .retain(|_, p| now.saturating_duration_since(p.updated) < timeout);
    }

    pub(super) fn handle(
        &mut self,
        root: Option<&Path>,
        allowed: bool,
        local_panel: bool,
        chunk: &PanelFileChunk,
    ) -> PanelFileUploadReply {
        self.handle_with_limits(root, allowed, local_panel, chunk, &UploadLimits::default(), None)
    }

    pub(super) fn handle_with_limits(
        &mut self,
        root: Option<&Path>,
        allowed: bool,
        local_panel: bool,
        chunk: &PanelFileChunk,
        limits: &UploadLimits,
        available_free_override: Option<u64>,
    ) -> PanelFileUploadReply {
        let result = if !allowed {
            Err(PanelFileOutcome::Disabled)
        } else if !local_panel {
            Err(PanelFileOutcome::Refused)
        } else {
            self.append(root, chunk, limits, available_free_override)
        };
        match result {
            Ok(path) => upload_reply(chunk, PanelFileOutcome::Ok, path),
            Err(outcome) => {
                self.pending.remove(&chunk.request_id);
                upload_reply(chunk, outcome, String::new())
            }
        }
    }

    fn append(
        &mut self,
        root: Option<&Path>,
        chunk: &PanelFileChunk,
        limits: &UploadLimits,
        available_free_override: Option<u64>,
    ) -> Result<String, PanelFileOutcome> {
        if chunk.seq == 0 {
            if self.pending.contains_key(&chunk.request_id) {
                return Err(PanelFileOutcome::Refused);
            }
            let used: u64 = self.pending.values().map(|p| p.progress.total).sum();
            if self.pending.len() >= MAX_PENDING || used.saturating_add(chunk.total_size) > MAX_PENDING_BYTES {
                return Err(PanelFileOutcome::RateLimited);
            }
            let mut progress = PanelUploadProgress::new(true);
            progress.accept(chunk)?;
            let mut pending = open_pending(root, chunk, progress, limits, available_free_override)?;
            pending
                .file
                .write_all(&chunk.data)
                .map_err(|_| PanelFileOutcome::Unavailable)?;
            if chunk.last {
                return commit_pending(&mut pending);
            }
            self.pending.insert(chunk.request_id, pending);
            return Ok(String::new());
        }
        let pending = self
            .pending
            .get_mut(&chunk.request_id)
            .ok_or(PanelFileOutcome::Refused)?;
        if pending.node != chunk.node_id || pending.panel != chunk.panel_id {
            return Err(PanelFileOutcome::Refused);
        }
        pending.progress.accept(chunk)?;
        pending
            .file
            .write_all(&chunk.data)
            .map_err(|_| PanelFileOutcome::Unavailable)?;
        pending.updated = Instant::now();
        if !chunk.last {
            return Ok(String::new());
        }
        let mut ready = self
            .pending
            .remove(&chunk.request_id)
            .ok_or(PanelFileOutcome::Unavailable)?;
        commit_pending(&mut ready)
    }

    pub(super) fn discard(
        &mut self,
        root: Option<&Path>,
        home: Option<&Path>,
        allowed: bool,
        local_panel: bool,
        req: &PanelFileDiscard,
    ) -> PanelFileDiscardReply {
        let outcome = if !allowed {
            PanelFileDiscardOutcome::Disabled
        } else if !local_panel {
            PanelFileDiscardOutcome::Refused
        } else if req.upload_request_id != 0 {
            self.cancel_pending(req)
        } else {
            discard_saved(root, home, req)
        };
        discard_reply(req, outcome)
    }

    fn cancel_pending(&mut self, req: &PanelFileDiscard) -> PanelFileDiscardOutcome {
        let matches = self
            .pending
            .get(&req.upload_request_id)
            .is_some_and(|p| p.node == req.node_id && p.panel == req.panel_id);
        if matches {
            self.pending.remove(&req.upload_request_id);
            PanelFileDiscardOutcome::Deleted
        } else {
            PanelFileDiscardOutcome::NotFound
        }
    }
}

fn map_open_dir_error(err: Errno) -> PanelFileDiscardOutcome {
    match err {
        Errno::NOENT => PanelFileDiscardOutcome::NotFound,
        Errno::LOOP | Errno::NOTDIR | Errno::ACCESS | Errno::INVAL => PanelFileDiscardOutcome::Refused,
        _ => PanelFileDiscardOutcome::Unavailable,
    }
}

fn discard_saved(root: Option<&Path>, home: Option<&Path>, req: &PanelFileDiscard) -> PanelFileDiscardOutcome {
    let path = Path::new(&req.saved_path);
    if !path.is_absolute()
        || !path
            .components()
            .all(|c| matches!(c, Component::RootDir | Component::Normal(_)))
    {
        return PanelFileDiscardOutcome::Refused;
    }
    let (Ok(node), Ok(panel)) = (node_folder(&req.node_id), panel_folder(&req.node_id, &req.panel_id)) else {
        return PanelFileDiscardOutcome::Refused;
    };
    let uploads = UploadRoots::new(root, home);
    match uploads.scope(path, &req.node_id, &req.panel_id) {
        UploadScope::Own(folder, rel) => {
            let Some(name) = rel.to_str() else {
                return PanelFileDiscardOutcome::Refused;
            };
            let in_cache = uploads.cache.as_deref().is_some_and(|c| folder.starts_with(c));
            let dir = if in_cache {
                let Some(root) = root else {
                    return PanelFileDiscardOutcome::Unavailable;
                };
                open_existing_panel_folder(root, [&node, &panel])
            } else {
                let Some(home) = home else {
                    return PanelFileDiscardOutcome::Unavailable;
                };
                open_existing_old_panel_folder(home, &panel)
            };
            match dir {
                Ok(fd) => remove_upload_file(&fd, name),
                Err(err) => map_open_dir_error(err),
            }
        }
        UploadScope::Other => PanelFileDiscardOutcome::Refused,
        UploadScope::Outside => {
            if uploads.cache.is_none()
                && let Some(expected) = root.and_then(|r| expected_panel_folder(r, [&node, &panel]))
                && path
                    .strip_prefix(&expected)
                    .is_ok_and(|rel| rel.to_str().is_some_and(is_upload_name))
            {
                return PanelFileDiscardOutcome::NotFound;
            }
            PanelFileDiscardOutcome::Refused
        }
    }
}

pub(crate) fn open_directory(path: &Path) -> Result<OwnedFd, Errno> {
    if !path.is_absolute() {
        return Err(Errno::INVAL);
    }
    let mut dir = openat(CWD, "/", DIRECTORY, Mode::empty())?;
    for part in path.components() {
        match part {
            Component::RootDir => {}
            Component::Normal(part) => {
                dir = openat(&dir, part, DIRECTORY, Mode::empty())?;
            }
            _ => return Err(Errno::INVAL),
        }
    }
    Ok(dir)
}

/// Open the temporary `.part` file for one upload in the folder of its panel below `root` after checking
/// folder quota and free filesystem space.
///
/// The age pass and the write run one after the other on the publisher thread, so the pass never meets a file
/// that a save still writes.
fn open_pending(
    root: Option<&Path>,
    chunk: &PanelFileChunk,
    progress: PanelUploadProgress,
    limits: &UploadLimits,
    available_free_override: Option<u64>,
) -> Result<Pending, PanelFileOutcome> {
    let fail = |_| PanelFileOutcome::Unavailable;
    let root = root.ok_or(PanelFileOutcome::Unavailable)?;
    let node = node_folder(&chunk.node_id)?;
    let folder = panel_folder(&chunk.node_id, &chunk.panel_id)?;
    let (dir, path) = open_panel_folder(root, [&node, &folder]).map_err(fail)?;
    make_room(
        &dir,
        chunk.total_size,
        SystemTime::now(),
        limits,
        available_free_override,
    )?;
    let id = Uuid::new_v4();
    let tmp_name = part_name(id);
    let final_name = saved_file_name(id, progress.file_name(), &chunk.media_type);
    let returned_path = path
        .join(&final_name)
        .into_os_string()
        .into_string()
        .map_err(|_| PanelFileOutcome::Unavailable)?;
    validate_panel_file_path(&returned_path).map_err(|_| PanelFileOutcome::Unavailable)?;
    let fd = openat(
        &dir,
        tmp_name.as_str(),
        OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )
    .map_err(fail)?;
    Ok(Pending {
        node: chunk.node_id.clone(),
        panel: chunk.panel_id.clone(),
        progress,
        dir,
        tmp_name,
        final_name,
        returned_path,
        file: File::from(fd),
        committed: false,
        updated: Instant::now(),
    })
}

fn commit_pending(pending: &mut Pending) -> Result<String, PanelFileOutcome> {
    // No `sync_all`: this runs on the publisher thread, and a flush of a 2 GiB upload would stall typing and
    // terminal export for seconds. An upload is a cache file; after a power loss the panel can find no file there.
    linkat(
        &pending.dir,
        pending.tmp_name.as_str(),
        &pending.dir,
        pending.final_name.as_str(),
        AtFlags::empty(),
    )
    .map_err(|_| PanelFileOutcome::Unavailable)?;
    let _ = unlinkat(&pending.dir, pending.tmp_name.as_str(), AtFlags::empty());
    pending.committed = true;
    Ok(pending.returned_path.clone())
}

#[cfg(test)]
fn save(
    root: Option<&Path>,
    chunk: &PanelFileChunk,
    data: &[u8],
    limits: &UploadLimits,
) -> Result<String, PanelFileOutcome> {
    let mut progress = PanelUploadProgress::new(true);
    let mut first = chunk.clone();
    first.data = data.to_vec();
    first.total_size = data.len() as u64;
    first.last = true;
    if first.media_type == "image/png" && horizon_sync_protocol::detect_allowed_panel_file_media_type(data).is_none() {
        first.media_type = horizon_sync_protocol::PANEL_FILE_MEDIA_OCTET_STREAM.into();
    }
    progress.accept(&first)?;
    let mut pending = open_pending(root, &first, progress, limits, None)?;
    pending
        .file
        .write_all(data)
        .map_err(|_| PanelFileOutcome::Unavailable)?;
    commit_pending(&mut pending)
}

/// The folders that hold uploads: the cache folder of this version and the folder of earlier versions.
#[derive(Clone, Debug, Default)]
pub(super) struct UploadRoots {
    /// The folder in the cache folder of the user. It holds one folder for each node.
    cache: Option<PathBuf>,
    /// The folder of earlier versions below the home folder. It holds the panel folders directly.
    old: Option<PathBuf>,
}

/// Where a path is in relation to the upload folders.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum UploadScope {
    /// Not in an upload folder.
    Outside,
    /// A complete upload of the named panel: its folder and the file name.
    Own(PathBuf, PathBuf),
    /// In an upload folder, but not a complete upload of the named panel.
    Other,
}

impl UploadRoots {
    /// `root` is the upload folder of this version. `home` holds the folder of earlier versions.
    pub(super) fn new(root: Option<&Path>, home: Option<&Path>) -> Self {
        Self {
            cache: root.and_then(|p| p.canonicalize().ok()),
            old: home.and_then(|p| p.join(OLD_UPLOADS).canonicalize().ok()),
        }
    }

    /// Classify the real path `canon` for a request that names `node` and `panel`.
    pub(super) fn scope(&self, canon: &Path, node: &str, panel: &str) -> UploadScope {
        let in_root = |root: &Option<PathBuf>| root.as_deref().is_some_and(|root| canon.starts_with(root));
        let (Ok(node), Ok(folder)) = (node_folder(node), panel_folder(node, panel)) else {
            return UploadScope::Other;
        };
        let folder = match (&self.cache, &self.old) {
            (Some(cache), _) if in_root(&self.cache) => cache.join(node).join(folder),
            (_, Some(old)) if in_root(&self.old) => old.join(folder),
            _ => return UploadScope::Outside,
        };
        match canon.strip_prefix(&folder) {
            Ok(rel) if rel.to_str().is_some_and(is_upload_name) => UploadScope::Own(folder, rel.to_path_buf()),
            _ => UploadScope::Other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn chunk(panel: &str, data: &[u8]) -> PanelFileChunk {
        PanelFileChunk {
            node_id: "n".into(),
            panel_id: panel.into(),
            request_id: 1,
            seq: 0,
            data: data.to_vec(),
            last: true,
            total_size: data.len() as u64,
            media_type: "image/png".into(),
            outcome: PanelFileOutcome::Ok as i32,
            detail: String::new(),
            file_name: String::new(),
        }
    }

    #[test]
    fn sync_scope_rejects_a_sibling_upload_and_relative_parent() {
        let tmp = tempfile::tempdir().expect("root");
        let root = tmp.path().canonicalize().expect("root");
        let cache = upload_root(&root, None);
        let limits = UploadLimits::default();
        let save_in =
            |from: &Path, panel| PathBuf::from(save(Some(from), &chunk(panel, b"png"), b"png", &limits).expect("save"));
        let own = save_in(&cache, "a");
        let sibling = save_in(&cache, "A");
        assert!(own.starts_with(&cache) && own.parent() != sibling.parent());
        assert_eq!(fs::read(&own).expect("saved"), b"png");
        assert_eq!(fs::read_dir(own.parent().expect("folder")).expect("dir").count(), 1);

        // A folder of earlier versions still holds files that a panel shows.
        let old_folder = root.join(OLD_UPLOADS).join(panel_folder("n", "a").expect("folder"));
        fs::create_dir_all(&old_folder).expect("old folder");
        let old = old_folder.join(own.file_name().expect("name"));
        fs::write(&old, b"png").expect("old upload");

        let uploads = UploadRoots::new(Some(&cache), Some(&root));
        let policy = crate::sync::panel_file::PanelFilePolicy::new(Some(root.clone()), None);
        let preview = |cwd: &Path, path: &str| {
            crate::sync::panel_file::resolve_panel_file_location(&policy, &uploads, Some(cwd), "n", "a", path)
        };
        for mine in [&own, &old] {
            let (folder, name) = preview(&root, &mine.to_string_lossy()).expect("own upload");
            assert_eq!(folder.join(name), **mine);
        }
        assert_eq!(preview(&root, &sibling.to_string_lossy()), Err("private_upload_folder"));
        // An unfinished file and a file that the home did not name are not uploads.
        let folder = own.parent().expect("folder");
        for name in [part_name(Uuid::new_v4()), "notes.png".to_owned()] {
            let entry = folder.join(&name);
            fs::write(&entry, b"png").expect("file");
            assert_eq!(preview(&root, &entry.to_string_lossy()), Err("private_upload_folder"));
        }
        assert_eq!(preview(&root, "../other/image.png"), Err("invalid_path"));
        let link = root.join("linked");
        std::os::unix::fs::symlink(&root, &link).expect("symlink");
        assert!(open_directory(&link).is_err());
        let project = root.join("project");
        fs::create_dir_all(project.join(".github")).expect("project");
        fs::write(project.join("file.pdf"), b"%PDF-1.7\n").expect("pdf");
        fs::write(project.join(".github/logo.png"), b"png").expect("logo");
        fs::create_dir_all(root.join(".ssh")).expect("ssh");
        fs::write(root.join(".ssh/card.png"), b"png").expect("card");
        assert!(preview(&project, "file.pdf").is_ok());
        // A dot folder of the project is served. A folder of the refuse list is not.
        assert!(preview(&project, ".github/logo.png").is_ok());
        assert_eq!(preview(&root, ".ssh/card.png"), Err("keys"));
    }

    #[test]
    fn sync_upload_refuses_a_file_that_does_not_fit_and_makes_room_by_age() {
        let tmp = tempfile::tempdir().expect("root");
        let cache = upload_root(&tmp.path().canonicalize().expect("root"), None);
        let small = UploadLimits {
            max_bytes: 5,
            ..UploadLimits::default()
        };
        let first = PathBuf::from(save(Some(&cache), &chunk("a", b"png"), b"png", &small).expect("first"));
        assert_eq!(
            save(Some(&cache), &chunk("a", b"png"), b"png", &small),
            Err(PanelFileOutcome::RateLimited)
        );
        // Another panel has its own folder and its own limit.
        assert!(save(Some(&cache), &chunk("b", b"png"), b"png", &small).is_ok());
        // An upload that is older than the age limit leaves the folder when the next upload arrives.
        File::options()
            .write(true)
            .open(&first)
            .expect("open")
            .set_modified(SystemTime::now() - small.max_age - Duration::from_mins(1))
            .expect("time");
        assert!(save(Some(&cache), &chunk("a", b"png"), b"png", &small).is_ok());
        assert!(!first.exists());
        assert_eq!(
            save(None, &chunk("a", b"png"), b"png", &small),
            Err(PanelFileOutcome::Unavailable)
        );
    }

    #[test]
    fn sync_discard_deletes_own_upload_in_cache_and_old_folder_and_refuses_unsafe_paths() {
        use std::os::unix::fs::PermissionsExt as _;

        let tmp = tempfile::tempdir().expect("root");
        let home = tmp.path().canonicalize().expect("home");
        let cache = upload_root(&home, None);
        let mut uploads = PanelUploads::default();
        let discard = |uploads: &mut PanelUploads, panel: &str, path: &str, allowed, local| {
            let req = PanelFileDiscard {
                node_id: "n".into(),
                panel_id: panel.into(),
                request_id: 1,
                saved_path: path.into(),
                upload_request_id: 0,
            };
            PanelFileDiscardOutcome::try_from(uploads.discard(Some(&cache), Some(&home), allowed, local, &req).outcome)
                .expect("outcome")
        };

        // Before the cache upload root exists, a valid upload path for this panel returns NotFound.
        let missing_dir = cache
            .join(node_folder("n").expect("node"))
            .join(panel_folder("n", "panel-1").expect("panel"));
        let missing = missing_dir.join(format!("{}.png", Uuid::new_v4()));
        assert_eq!(
            discard(&mut uploads, "panel-1", &missing.to_string_lossy(), true, true),
            PanelFileDiscardOutcome::NotFound
        );

        let png = b"\x89PNG\r\n\x1a\n1234";
        let saved = uploads.handle(Some(&cache), true, true, &chunk("panel-1", png));
        assert_eq!(saved.outcome, PanelFileOutcome::Ok as i32);
        let saved_path = PathBuf::from(&saved.saved_path);
        assert!(saved_path.is_file());
        let panel_dir = saved_path.parent().expect("panel dir");

        assert_eq!(
            discard(&mut uploads, "panel-1", &saved.saved_path, false, true),
            PanelFileDiscardOutcome::Disabled
        );
        assert_eq!(
            discard(&mut uploads, "panel-1", &saved.saved_path, true, false),
            PanelFileDiscardOutcome::Refused
        );
        assert_eq!(
            discard(&mut uploads, "panel-2", &saved.saved_path, true, true),
            PanelFileDiscardOutcome::Refused
        );

        let outside = home.join("outside.png");
        fs::write(&outside, png).expect("outside");
        let dotdot = format!(
            "{}/../{}",
            panel_dir.display(),
            saved_path.file_name().expect("name").to_string_lossy()
        );
        let custom = panel_dir.join("notes.png");
        fs::write(&custom, b"keep").expect("custom");
        let part = panel_dir.join(part_name(Uuid::new_v4()));
        fs::write(&part, b"part").expect("part");
        let subdir = panel_dir.join(format!("{}.png", Uuid::new_v4()));
        fs::create_dir(&subdir).expect("subdir");
        let symlink = panel_dir.join(format!("{}.png", Uuid::new_v4()));
        std::os::unix::fs::symlink(&outside, &symlink).expect("symlink");

        for unsafe_path in [
            outside.to_string_lossy().into_owned(),
            dotdot,
            custom.to_string_lossy().into_owned(),
            part.to_string_lossy().into_owned(),
            subdir.to_string_lossy().into_owned(),
            symlink.to_string_lossy().into_owned(),
        ] {
            assert_eq!(
                discard(&mut uploads, "panel-1", &unsafe_path, true, true),
                PanelFileDiscardOutcome::Refused
            );
        }
        assert!(outside.is_file() && custom.is_file() && part.is_file() && subdir.is_dir());

        assert_eq!(
            discard(&mut uploads, "panel-1", &saved.saved_path, true, true),
            PanelFileDiscardOutcome::Deleted
        );
        assert!(!saved_path.exists());
        assert_eq!(
            discard(&mut uploads, "panel-1", &saved.saved_path, true, true),
            PanelFileDiscardOutcome::NotFound
        );

        // A file in the legacy ~/.horizon-panel-files/panel-<digest>/ folder of the same panel can also be discarded.
        let old_dir = home
            .join(OLD_UPLOADS)
            .join(panel_folder("n", "panel-1").expect("panel"));
        fs::create_dir_all(&old_dir).expect("old dir");
        fs::set_permissions(home.join(OLD_UPLOADS), fs::Permissions::from_mode(0o700)).expect("mode");
        fs::set_permissions(&old_dir, fs::Permissions::from_mode(0o700)).expect("mode");
        let old_file = old_dir.join(format!("{}.png", Uuid::new_v4()));
        fs::write(&old_file, png).expect("old file");
        assert_eq!(
            discard(&mut uploads, "panel-1", &old_file.to_string_lossy(), true, true),
            PanelFileDiscardOutcome::Deleted
        );
        assert!(!old_file.exists());
        assert_eq!(
            discard(&mut uploads, "panel-1", &old_file.to_string_lossy(), true, true),
            PanelFileDiscardOutcome::NotFound
        );
    }

    #[test]
    fn sync_discard_cancels_in_progress_upload_and_returns_not_found_afterward() {
        let tmp = tempfile::tempdir().expect("root");
        let home = tmp.path().canonicalize().expect("home");
        let cache = upload_root(&home, None);
        let mut uploads = PanelUploads::default();
        let mut first = chunk("panel-1", b"\x89PNG\r\n\x1a\n");
        first.last = false;
        first.total_size = 16;
        let reply = uploads.handle(Some(&cache), true, true, &first);
        assert_eq!(reply.outcome, PanelFileOutcome::Ok as i32);

        let cancel = PanelFileDiscard {
            node_id: "n".into(),
            panel_id: "panel-1".into(),
            request_id: 2,
            saved_path: String::new(),
            upload_request_id: 1,
        };
        assert_eq!(
            uploads.discard(Some(&cache), Some(&home), true, true, &cancel).outcome,
            PanelFileDiscardOutcome::Deleted as i32
        );
        assert_eq!(
            uploads.discard(Some(&cache), Some(&home), true, true, &cancel).outcome,
            PanelFileDiscardOutcome::NotFound as i32
        );

        let mut second = chunk("panel-1", b"12345678");
        second.seq = 1;
        second.total_size = 16;
        assert_eq!(
            uploads.handle(Some(&cache), true, true, &second).outcome,
            PanelFileOutcome::Refused as i32
        );
    }

    #[test]
    fn sync_upload_saves_any_type_with_extension_rule_mode_0600_and_streaming_part_cleanup() {
        use std::os::unix::fs::PermissionsExt as _;

        let tmp = tempfile::tempdir().expect("root");
        let home = tmp.path().canonicalize().expect("home");
        let cache = upload_root(&home, None);
        let mut uploads = PanelUploads::default();

        assert_eq!(MAX_PENDING_BYTES, 4 * 1024 * 1024 * 1024);
        assert_eq!(UploadLimits::default().max_bytes, 4 * 1024 * 1024 * 1024);
        assert_eq!(UploadLimits::default().min_free_bytes, 1024 * 1024 * 1024);

        let cases: [(&str, Option<&str>); 5] = [
            ("report.ZIP", Some("zip")),
            ("a.tar.gz", Some("gz")),
            ("noext", None),
            ("x.abcdefghijklmnopqrst", None),
            ("clip.mp4", Some("mp4")),
        ];
        for (idx, (orig_name, expected_ext)) in cases.iter().enumerate() {
            let payload = b"PK\x03\x04synthetic-bytes";
            let c = PanelFileChunk {
                node_id: "n".into(),
                panel_id: "panel-1".into(),
                request_id: (idx + 10) as u64,
                seq: 0,
                data: payload.to_vec(),
                last: true,
                total_size: payload.len() as u64,
                media_type: horizon_sync_protocol::PANEL_FILE_MEDIA_OCTET_STREAM.into(),
                outcome: PanelFileOutcome::Ok as i32,
                detail: String::new(),
                file_name: (*orig_name).into(),
            };
            let reply = uploads.handle(Some(&cache), true, true, &c);
            assert_eq!(reply.outcome, PanelFileOutcome::Ok as i32, "case {orig_name}");
            let saved = PathBuf::from(&reply.saved_path);
            assert_eq!(fs::read(&saved).expect("read"), payload);
            assert_eq!(
                fs::metadata(&saved).expect("stat").permissions().mode() & 0o777,
                0o600,
                "saved file must be 0600"
            );
            let fname = saved.file_name().expect("fname").to_str().expect("utf8");
            assert!(is_upload_name(fname), "must be recognized as upload name: {fname}");
            assert_eq!(
                saved.extension().and_then(|e| e.to_str()),
                *expected_ext,
                "case {orig_name}"
            );
            assert!(!fname.contains("report"), "original stem must not appear in path");
        }

        // Streaming multi-chunk upload writes directly to .part and deletes .part on cancel.
        let c0 = PanelFileChunk {
            node_id: "n".into(),
            panel_id: "panel-stream".into(),
            request_id: 99,
            seq: 0,
            data: b"part0-bytes".to_vec(),
            last: false,
            total_size: 22,
            media_type: horizon_sync_protocol::PANEL_FILE_MEDIA_OCTET_STREAM.into(),
            outcome: PanelFileOutcome::Ok as i32,
            detail: String::new(),
            file_name: "movie.mp4".into(),
        };
        let r0 = uploads.handle(Some(&cache), true, true, &c0);
        assert_eq!(r0.outcome, PanelFileOutcome::Ok as i32);
        let stream_dir = cache
            .join(node_folder("n").expect("node"))
            .join(panel_folder("n", "panel-stream").expect("panel"));
        let part_entries: Vec<_> = fs::read_dir(&stream_dir).expect("dir").filter_map(Result::ok).collect();
        assert_eq!(part_entries.len(), 1, "chunk 0 must be written to a .part file on disk");
        assert_eq!(fs::read(part_entries[0].path()).expect("part"), b"part0-bytes");

        let cancel = PanelFileDiscard {
            node_id: "n".into(),
            panel_id: "panel-stream".into(),
            request_id: 100,
            saved_path: String::new(),
            upload_request_id: 99,
        };
        assert_eq!(
            uploads.discard(Some(&cache), Some(&home), true, true, &cancel).outcome,
            PanelFileDiscardOutcome::Deleted as i32
        );
        assert_eq!(
            fs::read_dir(&stream_dir).expect("dir").count(),
            0,
            "cancelling an in-progress upload must remove its .part file"
        );
    }

    #[test]
    fn sync_upload_refuses_when_free_space_after_file_is_below_1gib() {
        let tmp = tempfile::tempdir().expect("root");
        let home = tmp.path().canonicalize().expect("home");
        let cache = upload_root(&home, None);
        let mut uploads = PanelUploads::default();
        let limits = UploadLimits::default();
        let one_gib = limits.min_free_bytes;

        let c = PanelFileChunk {
            node_id: "n".into(),
            panel_id: "panel-space".into(),
            request_id: 1,
            seq: 0,
            data: b"hello-space".to_vec(),
            last: true,
            total_size: 11,
            media_type: horizon_sync_protocol::PANEL_FILE_MEDIA_OCTET_STREAM.into(),
            outcome: PanelFileOutcome::Ok as i32,
            detail: String::new(),
            file_name: "a.bin".into(),
        };

        // Free space after saving would be 1 GiB - 1 byte -> refused with RateLimited.
        let low = uploads.handle_with_limits(Some(&cache), true, true, &c, &limits, Some(one_gib + 10));
        assert_eq!(low.outcome, PanelFileOutcome::RateLimited as i32);

        // Free space after saving is exactly 1 GiB -> accepted.
        let ok = uploads.handle_with_limits(Some(&cache), true, true, &c, &limits, Some(one_gib + 11));
        assert_eq!(ok.outcome, PanelFileOutcome::Ok as i32);
    }
}

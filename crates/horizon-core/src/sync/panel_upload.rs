mod store;

use std::collections::HashMap;
use std::fs::File;
use std::io::Write as _;
use std::os::fd::OwnedFd;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use horizon_sync_protocol::{
    PanelFileChunk, PanelFileOutcome, PanelFileUploadReply, PanelUploadProgress, upload_reply, validate_panel_file_path,
};
use rustix::fs::{AtFlags, CWD, Mode, OFlags, linkat, openat, unlinkat};
use rustix::io::Errno;
use uuid::Uuid;

use super::panel_file_refuse::refused_below_home;

use self::store::{OLD_UPLOADS, is_upload_name, make_room, open_panel_folder, part_name};
pub(super) use self::store::{UploadKeeper, UploadLimits, node_folder, panel_folder, upload_root};

const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const MAX_PENDING: usize = 16;
const MAX_PENDING_BYTES: u64 = 64 * 1024 * 1024;

struct Pending {
    node: String,
    panel: String,
    progress: PanelUploadProgress,
    bytes: Vec<u8>,
    updated: Instant,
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
        let result = if !allowed {
            Err(PanelFileOutcome::Disabled)
        } else if !local_panel {
            Err(PanelFileOutcome::Refused)
        } else {
            self.append(root, chunk)
        };
        match result {
            Ok(path) => upload_reply(chunk, PanelFileOutcome::Ok, path),
            Err(outcome) => {
                self.pending.remove(&chunk.request_id);
                upload_reply(chunk, outcome, String::new())
            }
        }
    }

    fn append(&mut self, root: Option<&Path>, chunk: &PanelFileChunk) -> Result<String, PanelFileOutcome> {
        if chunk.seq == 0 {
            if self.pending.contains_key(&chunk.request_id) {
                return Err(PanelFileOutcome::Refused);
            }
            let used: u64 = self.pending.values().map(|p| p.progress.total).sum();
            if self.pending.len() >= MAX_PENDING || used.saturating_add(chunk.total_size) > MAX_PENDING_BYTES {
                return Err(PanelFileOutcome::RateLimited);
            }
            self.pending.insert(
                chunk.request_id,
                Pending {
                    node: chunk.node_id.clone(),
                    panel: chunk.panel_id.clone(),
                    progress: PanelUploadProgress::default(),
                    bytes: Vec::new(),
                    updated: Instant::now(),
                },
            );
        }
        let pending = self
            .pending
            .get_mut(&chunk.request_id)
            .ok_or(PanelFileOutcome::Refused)?;
        if pending.node != chunk.node_id || pending.panel != chunk.panel_id {
            return Err(PanelFileOutcome::Refused);
        }
        pending.progress.accept(chunk)?;
        if chunk.seq == 0 {
            pending
                .bytes
                .try_reserve_exact(usize::try_from(chunk.total_size).map_err(|_| PanelFileOutcome::Refused)?)
                .map_err(|_| PanelFileOutcome::Unavailable)?;
        }
        pending.bytes.extend_from_slice(&chunk.data);
        pending.updated = Instant::now();
        if !chunk.last {
            return Ok(String::new());
        }
        let ready = self
            .pending
            .remove(&chunk.request_id)
            .ok_or(PanelFileOutcome::Unavailable)?;
        save(root, chunk, &ready.bytes, &UploadLimits::default())
    }
}

pub(super) fn open_directory(path: &Path) -> Result<OwnedFd, Errno> {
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

/// Save one complete upload in the folder of its panel below `root`, and return the path for the panel.
///
/// The age pass and the write run one after the other on the publisher thread, so the pass never meets a file
/// that a save still writes.
fn save(
    root: Option<&Path>,
    chunk: &PanelFileChunk,
    data: &[u8],
    limits: &UploadLimits,
) -> Result<String, PanelFileOutcome> {
    let fail = |_| PanelFileOutcome::Unavailable;
    let root = root.ok_or(PanelFileOutcome::Unavailable)?;
    let node = node_folder(&chunk.node_id)?;
    let folder = panel_folder(&chunk.node_id, &chunk.panel_id)?;
    let (dir, path) = open_panel_folder(root, [&node, &folder]).map_err(fail)?;
    make_room(&dir, data.len() as u64, SystemTime::now(), limits)?;
    let ext = chunk
        .media_type
        .split_once('/')
        .map(|(_, ext)| ext)
        .ok_or(PanelFileOutcome::Refused)?;
    let id = Uuid::new_v4();
    let tmp = part_name(id);
    let name = format!("{id}.{ext}");
    let returned = path
        .join(&name)
        .into_os_string()
        .into_string()
        .map_err(|_| PanelFileOutcome::Unavailable)?;
    validate_panel_file_path(&returned).map_err(|_| PanelFileOutcome::Unavailable)?;
    let fd = openat(
        &dir,
        tmp.as_str(),
        OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )
    .map_err(fail)?;
    let mut file = File::from(fd);
    let result = file
        .write_all(data)
        .and_then(|()| file.sync_all())
        .map_err(|_| PanelFileOutcome::Unavailable)
        .and_then(|()| linkat(&dir, tmp.as_str(), &dir, name.as_str(), AtFlags::empty()).map_err(fail));
    let _ = unlinkat(&dir, tmp.as_str(), AtFlags::empty());
    result.map(|()| returned)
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

/// The private upload tree stays outside the working-folder grant, including when panels share a folder.
pub(super) fn preview_location(
    home: Option<&Path>,
    uploads: &UploadRoots,
    cwd: &Path,
    node: &str,
    panel: &str,
    requested: &Path,
) -> Result<(PathBuf, PathBuf), &'static str> {
    let home = home.and_then(|p| p.canonicalize().ok()).ok_or("no_home_dir")?;
    if requested.components().any(|c| c == Component::ParentDir) {
        return Err("invalid_path");
    }
    let expanded;
    let requested = if let Ok(rest) = requested.strip_prefix("~") {
        expanded = home.join(rest);
        expanded.as_path()
    } else {
        requested
    };
    let root_cwd = cwd.canonicalize().map_err(|_| "no_working_folder")?;
    let path = if requested.is_absolute() && cwd.is_absolute() {
        requested
            .strip_prefix(cwd)
            .map_or_else(|_| requested.to_path_buf(), |rel| root_cwd.join(rel))
    } else {
        root_cwd.join(requested)
    };
    match uploads.scope(&path, node, panel) {
        UploadScope::Own(root, rel) => return Ok((root, rel)),
        UploadScope::Other => return Err("private_upload_folder"),
        UploadScope::Outside => {}
    }
    let rel = path.strip_prefix(&root_cwd).map_err(|_| "outside_allowed_roots")?;
    if rel.as_os_str().is_empty() || rel.components().any(|c| !matches!(c, Component::Normal(_))) {
        return Err("invalid_path");
    }
    if let Ok(below_home) = path.strip_prefix(&home)
        && let Some(group) = refused_below_home(below_home)
    {
        return Err(group);
    }
    Ok((root_cwd, rel.to_path_buf()))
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
        let preview = |cwd: &Path, path: &Path| preview_location(Some(&root), &uploads, cwd, "n", "a", path);
        for mine in [&own, &old] {
            let (folder, name) = preview(&root, mine).expect("own upload");
            assert_eq!(folder.join(name), **mine);
        }
        assert_eq!(preview(&root, &sibling), Err("private_upload_folder"));
        // An unfinished file and a file that the home did not name are not uploads.
        let folder = own.parent().expect("folder");
        for name in [part_name(Uuid::new_v4()), "notes.png".to_owned()] {
            fs::write(folder.join(&name), b"png").expect("file");
            assert_eq!(preview(&root, &folder.join(&name)), Err("private_upload_folder"));
        }
        assert!(preview(&root, Path::new("../other/image.png")).is_err());
        let link = root.join("linked");
        std::os::unix::fs::symlink(&root, &link).expect("symlink");
        assert!(open_directory(&link).is_err());
        fs::create_dir(root.join("project")).expect("project");
        assert!(preview(&root.join("project"), Path::new("file.pdf")).is_ok());
        // A dot folder of the project is served. A folder of the refuse list is not.
        assert!(preview(&root.join("project"), Path::new(".github/logo.png")).is_ok());
        assert_eq!(preview(&root, Path::new(".ssh/card.png")), Err("keys"));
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
}

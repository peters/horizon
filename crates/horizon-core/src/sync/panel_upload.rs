use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs::File;
use std::io::Write as _;
use std::os::fd::OwnedFd;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    PanelFileChunk, PanelFileOutcome, PanelFileUploadReply, PanelUploadProgress, upload_reply,
    validate_panel_file_path, validate_sync_id,
};
use rustix::fs::{AtFlags, CWD, Dir, Mode, OFlags, fstat, linkat, mkdirat, openat, unlinkat};
use rustix::io::Errno;
use rustix::process::getuid;
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

pub(super) const UPLOADS: &str = ".horizon-panel-files";
const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const MAX_PENDING: usize = 16;
const MAX_PENDING_BYTES: u64 = 64 * 1024 * 1024;
const MAX_FILES_PER_PANEL: usize = 32;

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
        home: Option<&Path>,
        allowed: bool,
        local_panel: bool,
        chunk: &PanelFileChunk,
    ) -> PanelFileUploadReply {
        let result = if !allowed {
            Err(PanelFileOutcome::Disabled)
        } else if !local_panel {
            Err(PanelFileOutcome::Refused)
        } else {
            self.append(home, chunk)
        };
        match result {
            Ok(path) => upload_reply(chunk, PanelFileOutcome::Ok, path),
            Err(outcome) => {
                self.pending.remove(&chunk.request_id);
                upload_reply(chunk, outcome, String::new())
            }
        }
    }

    fn append(&mut self, home: Option<&Path>, chunk: &PanelFileChunk) -> Result<String, PanelFileOutcome> {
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
        save(home, chunk, &ready.bytes)
    }
}

fn panel_parts(node: &str, panel: &str) -> Result<[String; 2], PanelFileOutcome> {
    validate_sync_id(node, "node")
        .and_then(|()| validate_sync_id(panel, "panel"))
        .map_err(|_| PanelFileOutcome::Refused)?;
    // Keep case-sensitive wire identities distinct on case-insensitive filesystems.
    let mut folder = String::from("panel-");
    for byte in Sha256::digest(format!("{node}/{panel}")) {
        let _ = write!(folder, "{byte:02x}");
    }
    Ok([UPLOADS.into(), folder])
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

fn private_child(parent: &OwnedFd, name: &str) -> Result<OwnedFd, Errno> {
    match mkdirat(parent, name, Mode::RWXU) {
        Ok(()) | Err(Errno::EXIST) => {}
        Err(e) => return Err(e),
    }
    let dir = openat(parent, name, DIRECTORY, Mode::empty())?;
    let stat = fstat(&dir)?;
    if stat.st_uid != getuid().as_raw() || stat.st_mode & 0o077 != 0 {
        return Err(Errno::ACCESS);
    }
    Ok(dir)
}

fn save(home: Option<&Path>, chunk: &PanelFileChunk, data: &[u8]) -> Result<String, PanelFileOutcome> {
    let fail = |_| PanelFileOutcome::Unavailable;
    let mut path = home
        .and_then(|p| p.canonicalize().ok())
        .ok_or(PanelFileOutcome::Unavailable)?;
    let mut dir = open_directory(&path).map_err(fail)?;
    for part in panel_parts(&chunk.node_id, &chunk.panel_id)? {
        dir = private_child(&dir, &part).map_err(fail)?;
        path.push(part);
    }
    let entries = Dir::read_from(&dir).map_err(fail)?;
    if entries
        .filter(|e| {
            e.as_ref()
                .map_or(true, |e| !matches!(e.file_name().to_bytes(), b"." | b".."))
        })
        .take(MAX_FILES_PER_PANEL)
        .count()
        >= MAX_FILES_PER_PANEL
    {
        return Err(PanelFileOutcome::RateLimited);
    }
    let ext = chunk
        .media_type
        .split_once('/')
        .map(|(_, ext)| ext)
        .ok_or(PanelFileOutcome::Refused)?;
    let id = Uuid::new_v4();
    let tmp = format!(".{id}.part");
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

/// The private upload tree stays outside the working-folder grant, including when panels share a folder.
pub(super) fn preview_location(
    home: Option<&Path>,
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
    let root = if path.starts_with(home.join(UPLOADS)) {
        panel_parts(node, panel)
            .map_err(|_| "invalid_panel")?
            .iter()
            .fold(home, |p, s| p.join(s))
    } else {
        root_cwd
    };
    let rel = path.strip_prefix(&root).map_err(|_| "outside_allowed_roots")?;
    if rel.as_os_str().is_empty()
        || rel
            .components()
            .any(|c| !matches!(c, Component::Normal(s) if !s.as_encoded_bytes().starts_with(b".")))
    {
        return Err("invalid_path");
    }
    Ok((root.clone(), rel.to_path_buf()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn sync_scope_rejects_a_sibling_upload_and_relative_parent() {
        let tmp = tempfile::tempdir().expect("root");
        let root = tmp.path().canonicalize().expect("root");
        let upload = |panel| {
            panel_parts("n", panel)
                .expect("folder")
                .iter()
                .fold(root.clone(), |p, s| p.join(s))
                .join("image.png")
        };
        let own = upload("a");
        let sibling = upload("A");
        assert_ne!(own, sibling);
        assert!(preview_location(Some(&root), &root, "n", "a", &own).is_ok());
        assert!(preview_location(Some(&root), &root, "n", "a", &sibling).is_err());
        assert!(preview_location(Some(&root), &root, "n", "a", Path::new("../other/image.png")).is_err());
        let link = root.join("linked");
        std::os::unix::fs::symlink(&root, &link).expect("symlink");
        assert!(open_directory(&link).is_err());
        fs::create_dir(root.join("project")).expect("project");
        assert!(preview_location(Some(&root), &root.join("project"), "n", "a", Path::new("file.pdf")).is_ok());
    }
}

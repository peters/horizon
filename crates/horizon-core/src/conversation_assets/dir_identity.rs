//! Directory-identity (`st_dev`, `st_ino`) primitives for private Device Sync upload isolation.
//!
//! Every upload-tree isolation check and own-upload parent proof reads `(st_dev, st_ino)`
//! from opened Unix directory handles through [`std::os::unix::fs::MetadataExt`], never
//! from path spelling, `Path::starts_with`, string comparison, `canonicalize` of request
//! paths, or case folding.

use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Component, Path, PathBuf};

use rustix::fs::{AtFlags, CWD, FileType, Mode, OFlags, fstat, openat, readlinkat, statat};
use rustix::io::Errno;

use super::AssetResolveError;
use super::kept::{kept_root, open_existing_kept_root};
use super::resolve::MAX_SYMLINK_HOPS;
use super::upload::PanelUploadScope;
use crate::sync::panel_upload::{open_existing_old_upload_root, open_existing_upload_root, upload_root};

const MAX_DIR_WALK_COMPONENTS: usize = 256;

const DIR_OPEN_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

/// Device and inode identity obtained from an opened Unix directory handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DirIdentity {
    pub(super) dev: u64,
    pub(super) ino: u64,
}

impl DirIdentity {
    pub(super) fn from_metadata(meta: &std::fs::Metadata) -> Self {
        Self {
            dev: meta.dev(),
            ino: meta.ino(),
        }
    }

    pub(super) fn from_file(file: &File) -> Result<Self, AssetResolveError> {
        file.metadata()
            .map(|meta| Self::from_metadata(&meta))
            .map_err(|_| AssetResolveError::OutsideAllowedRoots)
    }

    pub(super) const fn from_pair((dev, ino): (u64, u64)) -> Self {
        Self { dev, ino }
    }
}

struct OpenedTreeRoot {
    // Kept open for the duration of resolution so the kernel cannot recycle its inode.
    _handle: File,
    id: DirIdentity,
}

/// Opened handles and `(st_dev, st_ino)` identities of the private Device Sync
/// upload roots (current cache tree and legacy `.horizon-panel-files` tree), and of
/// the folder with the copies of sent pictures.
pub(super) struct PrivateUploadTrees {
    roots: Vec<OpenedTreeRoot>,
    #[cfg(test)]
    extra_ids: Vec<DirIdentity>,
}

impl PrivateUploadTrees {
    /// Open existing private upload roots without following symlinks below the
    /// trusted cache/home folders and record their `(st_dev, st_ino)` identities.
    pub(super) fn open(scope: Option<&PanelUploadScope>, home_dir: Option<&Path>) -> Self {
        let mut roots: Vec<OpenedTreeRoot> = Vec::new();
        let cache_env = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from);
        let mut push_root = |handle: File| {
            if let Ok(id) = DirIdentity::from_file(&handle)
                && !roots.iter().any(|existing| existing.id == id)
            {
                roots.push(OpenedTreeRoot { _handle: handle, id });
            }
        };

        if let Some(scope) = scope {
            if let Some(cache_path) = scope.upload_root() {
                if let Some(handle) = open_existing_upload_root(cache_path) {
                    push_root(handle);
                }
                if let Some(handle) = open_existing_kept_root(&kept_root(cache_path)) {
                    push_root(handle);
                }
            } else if let Some(home) = scope.home_dir().or(home_dir) {
                let fallback = upload_root(home, cache_env.clone());
                if let Some(handle) = open_existing_upload_root(&fallback) {
                    push_root(handle);
                }
            }
            if let Some(home) = scope.home_dir()
                && let Some(handle) = open_existing_old_upload_root(home)
            {
                push_root(handle);
            }
        }
        if let Some(home) = home_dir {
            let default_cache = upload_root(home, cache_env);
            if let Some(handle) = open_existing_upload_root(&default_cache) {
                push_root(handle);
            }
            if let Some(handle) = open_existing_kept_root(&kept_root(&default_cache)) {
                push_root(handle);
            }
            if let Some(handle) = open_existing_old_upload_root(home) {
                push_root(handle);
            }
        }

        Self {
            roots,
            #[cfg(test)]
            extra_ids: Vec::new(),
        }
    }

    #[cfg(test)]
    pub(super) fn with_extra_id(mut self, id: DirIdentity) -> Self {
        self.extra_ids.push(id);
        self
    }

    /// Return `true` when `id` matches any recorded private upload root.
    pub(super) fn contains(&self, id: DirIdentity) -> bool {
        let in_opened = self.roots.iter().any(|root| root.id == id);
        #[cfg(test)]
        {
            in_opened || self.extra_ids.contains(&id)
        }
        #[cfg(not(test))]
        {
            in_opened
        }
    }
}

pub(super) fn map_walk_errno(err: Errno) -> AssetResolveError {
    match err {
        Errno::NOENT => AssetResolveError::Missing,
        Errno::NOTDIR => AssetResolveError::NotRegularFile,
        Errno::NAMETOOLONG | Errno::INVAL => AssetResolveError::InvalidSyntax,
        _ => AssetResolveError::OutsideAllowedRoots,
    }
}

pub(super) fn open_dir_handle_unix(
    parent: &File,
    name: &OsStr,
    allow_search_only: bool,
) -> Result<File, AssetResolveError> {
    match openat(parent, name, DIR_OPEN_FLAGS, Mode::empty()) {
        Ok(fd) => Ok(File::from(fd)),
        #[cfg(target_os = "linux")]
        Err(Errno::ACCESS) if allow_search_only => openat(parent, name, DIR_OPEN_FLAGS | OFlags::PATH, Mode::empty())
            .map(File::from)
            .map_err(map_walk_errno),
        Err(err) => {
            let _ = allow_search_only;
            Err(map_walk_errno(err))
        }
    }
}

pub(super) fn open_verified_dir_unix(
    cur_dir: &File,
    name: &OsStr,
    expected: &rustix::fs::Stat,
    allow_search_only: bool,
) -> Result<(File, DirIdentity), AssetResolveError> {
    let next_dir = open_dir_handle_unix(cur_dir, name, allow_search_only)?;
    let next_st = fstat(&next_dir).map_err(map_walk_errno)?;
    if FileType::from_raw_mode(next_st.st_mode) != FileType::Directory
        || next_st.st_dev != expected.st_dev
        || next_st.st_ino != expected.st_ino
    {
        return Err(AssetResolveError::OutsideAllowedRoots);
    }
    let id = DirIdentity::from_file(&next_dir)?;
    Ok((next_dir, id))
}

/// Open a canonicalized directory root step by step from `/` without following symlinks,
/// refusing immediately if any opened directory matches `private_trees`.
pub(super) fn open_confined_root_unix(
    canon_root: &Path,
    private_trees: &PrivateUploadTrees,
) -> Result<File, AssetResolveError> {
    if !canon_root.is_absolute() {
        return Err(AssetResolveError::OutsideAllowedRoots);
    }
    let mut dir = File::from(openat(CWD, "/", DIR_OPEN_FLAGS, Mode::empty()).map_err(map_walk_errno)?);
    if private_trees.contains(DirIdentity::from_file(&dir)?) {
        return Err(AssetResolveError::OutsideAllowedRoots);
    }
    let parts: Vec<&OsStr> = canon_root
        .components()
        .filter_map(|comp| match comp {
            Component::RootDir => None,
            Component::Normal(seg) => Some(Ok(seg)),
            _ => Some(Err(AssetResolveError::OutsideAllowedRoots)),
        })
        .collect::<Result<_, _>>()?;
    for (idx, part) in parts.iter().enumerate() {
        let is_last = idx + 1 == parts.len();
        dir = open_dir_handle_unix(&dir, part, !is_last)?;
        if private_trees.contains(DirIdentity::from_file(&dir)?) {
            return Err(AssetResolveError::OutsideAllowedRoots);
        }
    }
    Ok(dir)
}

enum WalkPart {
    CurDir,
    ParentDir,
    Normal(OsString),
}

fn expand_symlink_step(
    dir_stack: &mut Vec<File>,
    name_stack: Option<&mut Vec<OsString>>,
    name: &OsStr,
    hops: &mut usize,
    pending: &mut VecDeque<WalkPart>,
) -> Result<(), AssetResolveError> {
    if *hops >= MAX_SYMLINK_HOPS {
        return Err(AssetResolveError::OutsideAllowedRoots);
    }
    *hops += 1;
    let target_cstr = {
        let Some(cur_dir) = dir_stack.last() else {
            return Err(AssetResolveError::OutsideAllowedRoots);
        };
        readlinkat(cur_dir, name, Vec::new()).map_err(map_walk_errno)?
    };
    let target_bytes = target_cstr.as_bytes();
    if target_bytes.is_empty() {
        return Err(AssetResolveError::OutsideAllowedRoots);
    }
    let target_path = Path::new(OsStr::from_bytes(target_bytes));
    let mut added = Vec::new();
    let mut is_abs = false;
    for comp in target_path.components() {
        match comp {
            Component::RootDir => is_abs = true,
            Component::CurDir => added.push(WalkPart::CurDir),
            Component::ParentDir => added.push(WalkPart::ParentDir),
            Component::Normal(seg) => added.push(WalkPart::Normal(seg.to_os_string())),
            Component::Prefix(_) => return Err(AssetResolveError::OutsideAllowedRoots),
        }
    }
    if pending.len().saturating_add(added.len()) > MAX_DIR_WALK_COMPONENTS {
        return Err(AssetResolveError::OutsideAllowedRoots);
    }
    if is_abs {
        dir_stack.truncate(1);
        if let Some(names) = name_stack {
            names.clear();
        }
    }
    for part in added.into_iter().rev() {
        pending.push_front(part);
    }
    Ok(())
}

/// Walk `path` from `/` following symlinks up to [`MAX_SYMLINK_HOPS`], refusing immediately
/// if any opened directory matches `private_trees`.
pub(super) fn open_dir_following_symlinks_refusing_private_trees(
    path: &Path,
    private_trees: &PrivateUploadTrees,
) -> Result<(File, PathBuf), AssetResolveError> {
    if !path.is_absolute() {
        return Err(AssetResolveError::OutsideAllowedRoots);
    }
    let root_dir = File::from(openat(CWD, "/", DIR_OPEN_FLAGS, Mode::empty()).map_err(map_walk_errno)?);
    if private_trees.contains(DirIdentity::from_file(&root_dir)?) {
        return Err(AssetResolveError::OutsideAllowedRoots);
    }
    let mut dir_stack = vec![root_dir];
    let mut name_stack: Vec<OsString> = Vec::new();
    let mut pending = VecDeque::new();
    let mut hops: usize = 0;

    for comp in path.components() {
        match comp {
            Component::RootDir | Component::CurDir => {}
            Component::Normal(seg) => pending.push_back(WalkPart::Normal(seg.to_os_string())),
            Component::ParentDir | Component::Prefix(_) => return Err(AssetResolveError::OutsideAllowedRoots),
        }
    }

    while let Some(part) = pending.pop_front() {
        match part {
            WalkPart::CurDir => {}
            WalkPart::ParentDir => {
                if dir_stack.len() > 1 {
                    dir_stack.pop();
                    name_stack.pop();
                }
            }
            WalkPart::Normal(name) => {
                let st = {
                    let Some(cur_dir) = dir_stack.last() else {
                        return Err(AssetResolveError::OutsideAllowedRoots);
                    };
                    statat(cur_dir, name.as_os_str(), AtFlags::SYMLINK_NOFOLLOW).map_err(map_walk_errno)?
                };
                match FileType::from_raw_mode(st.st_mode) {
                    FileType::Symlink => {
                        expand_symlink_step(
                            &mut dir_stack,
                            Some(&mut name_stack),
                            name.as_os_str(),
                            &mut hops,
                            &mut pending,
                        )?;
                    }
                    FileType::Directory => {
                        let allow_search_only = !pending.is_empty();
                        let (next_dir, next_id) = {
                            let Some(cur_dir) = dir_stack.last() else {
                                return Err(AssetResolveError::OutsideAllowedRoots);
                            };
                            open_verified_dir_unix(cur_dir, name.as_os_str(), &st, allow_search_only)?
                        };
                        if private_trees.contains(next_id) {
                            return Err(AssetResolveError::OutsideAllowedRoots);
                        }
                        dir_stack.push(next_dir);
                        name_stack.push(name);
                    }
                    _ => return Err(AssetResolveError::NotRegularFile),
                }
            }
        }
    }

    let Some(final_dir) = dir_stack.pop() else {
        return Err(AssetResolveError::OutsideAllowedRoots);
    };
    let mut canon_path = PathBuf::from("/");
    for seg in name_stack {
        canon_path.push(seg);
    }
    Ok((final_dir, canon_path))
}

pub(super) enum ParentWalk {
    Opened {
        id: DirIdentity,
        entered_private_tree: bool,
    },
    RefusedPrivateTree,
    Outside,
}

const fn parent_walk_stop(entered_private_tree: bool) -> ParentWalk {
    if entered_private_tree {
        ParentWalk::RefusedPrivateTree
    } else {
        ParentWalk::Outside
    }
}

/// Walk `parent_segments` from `/` by opened directory identity to prove whether the
/// requested parent directory is the panel's own upload folder.
///
/// Follows symlinks only before entering `private_trees` (for example `/var` ->
/// `/private/var` or a symlinked cache/home folder), stops as soon as any opened
/// directory is outside `allowed_ancestors`, and refuses symlinks inside private trees.
pub(super) fn walk_own_upload_parent(
    parent_segments: &[&OsStr],
    private_trees: &PrivateUploadTrees,
    allowed_ancestors: &[DirIdentity],
) -> ParentWalk {
    let Ok(slash_fd) = openat(CWD, "/", DIR_OPEN_FLAGS, Mode::empty()) else {
        return ParentWalk::Outside;
    };
    let slash_dir = File::from(slash_fd);
    let Ok(slash_identity) = DirIdentity::from_file(&slash_dir) else {
        return ParentWalk::Outside;
    };
    let mut entered_private_tree = private_trees.contains(slash_identity);
    let mut dir_stack = vec![slash_dir];
    let mut pending: VecDeque<WalkPart> = parent_segments
        .iter()
        .map(|seg| WalkPart::Normal((*seg).to_os_string()))
        .collect();
    let mut hops: usize = 0;

    while let Some(part) = pending.pop_front() {
        match part {
            WalkPart::CurDir => {}
            WalkPart::ParentDir => {
                if entered_private_tree {
                    return ParentWalk::RefusedPrivateTree;
                }
                if dir_stack.len() > 1 {
                    dir_stack.pop();
                }
            }
            WalkPart::Normal(seg) => {
                let st = {
                    let Some(cur_dir) = dir_stack.last() else {
                        return ParentWalk::Outside;
                    };
                    match statat(cur_dir, seg.as_os_str(), AtFlags::SYMLINK_NOFOLLOW) {
                        Ok(st) => st,
                        Err(_) => return parent_walk_stop(entered_private_tree),
                    }
                };
                match FileType::from_raw_mode(st.st_mode) {
                    FileType::Symlink => {
                        if entered_private_tree {
                            return ParentWalk::RefusedPrivateTree;
                        }
                        if expand_symlink_step(&mut dir_stack, None, seg.as_os_str(), &mut hops, &mut pending).is_err()
                        {
                            return ParentWalk::Outside;
                        }
                    }
                    FileType::Directory => {
                        let allow_search_only = !pending.is_empty();
                        let (next_dir, id) = {
                            let Some(cur_dir) = dir_stack.last() else {
                                return ParentWalk::Outside;
                            };
                            match open_verified_dir_unix(cur_dir, seg.as_os_str(), &st, allow_search_only) {
                                Ok(opened) => opened,
                                Err(_) => return parent_walk_stop(entered_private_tree),
                            }
                        };
                        if private_trees.contains(id) {
                            entered_private_tree = true;
                        }
                        if !allowed_ancestors.contains(&id) {
                            return parent_walk_stop(entered_private_tree);
                        }
                        dir_stack.push(next_dir);
                    }
                    _ => return parent_walk_stop(entered_private_tree),
                }
            }
        }
    }

    let Some(opened_parent) = dir_stack.last() else {
        return ParentWalk::Outside;
    };
    let Ok(id) = DirIdentity::from_file(opened_parent) else {
        return parent_walk_stop(entered_private_tree);
    };
    ParentWalk::Opened {
        id,
        entered_private_tree,
    }
}

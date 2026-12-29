//! Panel-scoped Device Sync upload root resolution for conversation image embeds.
//!
//! Isolation of private Device Sync upload trees and ownership of a panel's own
//! upload folder are decided strictly by the Unix `(st_dev, st_ino)` identity of
//! opened directory handles (never by path spelling, `Path::starts_with`, string
//! comparison, `canonicalize` of a request path, or case folding).

use std::ffi::OsStr;
use std::fs::File;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use rustix::fs::{AtFlags, FileType, Mode, OFlags, fstat, openat, statat};
use rustix::process::getuid;

use super::dir_identity::{DirIdentity, ParentWalk, PrivateUploadTrees, map_walk_errno, walk_own_upload_parent};
use super::{AssetResolveError, ConversationAssetRoots, OpenedAsset, ResolvedAsset};
use crate::sync::PanelFilePolicy;
use crate::sync::panel_upload::{
    OpenedPanelFolder, is_upload_name, node_folder, open_existing_old_panel_folder_for_uid,
    open_existing_panel_folder_for_uid, panel_folder, upload_root,
};

#[derive(Debug, PartialEq, Eq)]
struct PanelUploadScopeData {
    upload_root: Option<PathBuf>,
    home_dir: Option<PathBuf>,
    node_id: String,
    panel_id: String,
    expected_uid: u32,
}

/// Panel-scoped Device Sync upload policy for conversation asset resolution.
///
/// Permits reading complete uploaded files (`is_upload_name`) directly inside
/// the private upload folder of `(node_id, panel_id)` (either the current cache
/// folder or the legacy `~/.horizon-panel-files` folder), while denying every
/// other path inside either private upload tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanelUploadScope(Arc<PanelUploadScopeData>);

impl PanelUploadScope {
    /// Create a validated upload scope for `(node_id, panel_id)` owned by the
    /// current process user, or `None` when either identifier is invalid.
    #[must_use]
    pub fn new(
        upload_root: Option<PathBuf>,
        home_dir: Option<PathBuf>,
        node_id: impl Into<String>,
        panel_id: impl Into<String>,
    ) -> Option<Self> {
        let node_id = node_id.into();
        let panel_id = panel_id.into();
        node_folder(&node_id).ok()?;
        panel_folder(&node_id, &panel_id).ok()?;
        Some(Self(Arc::new(PanelUploadScopeData {
            upload_root,
            home_dir,
            node_id,
            panel_id,
            expected_uid: getuid().as_raw(),
        })))
    }

    /// Derive the upload scope for `(node_id, panel_id)` from process
    /// environment variables without performing filesystem I/O.
    #[must_use]
    pub fn from_env(node_id: &str, panel_id: &str) -> Option<Self> {
        let home_dir = crate::user_home_dir();
        let cache = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from);
        let upload_dir = home_dir.as_deref().map(|home| upload_root(home, cache));
        Self::new(upload_dir, home_dir, node_id, panel_id)
    }

    /// Derive the upload scope for `(node_id, panel_id)` from a
    /// [`PanelFilePolicy`], matching the path route's upload root and owner.
    #[must_use]
    pub fn from_policy(policy: &PanelFilePolicy, node_id: &str, panel_id: &str) -> Option<Self> {
        Self::new(policy.upload_dir.clone(), policy.home_dir.clone(), node_id, panel_id)
            .map(|scope| scope.with_expected_uid(policy.expected_uid))
    }

    /// Override the expected Unix UID for owner checks (used by tests).
    #[must_use]
    pub fn with_expected_uid(self, uid: u32) -> Self {
        Self(Arc::new(PanelUploadScopeData {
            upload_root: self.0.upload_root.clone(),
            home_dir: self.0.home_dir.clone(),
            node_id: self.0.node_id.clone(),
            panel_id: self.0.panel_id.clone(),
            expected_uid: uid,
        }))
    }

    /// Root folder of current uploads (`<cache>/horizon/panel-files`).
    #[must_use]
    pub fn upload_root(&self) -> Option<&Path> {
        self.0.upload_root.as_deref()
    }

    /// User home folder (holds legacy `<home>/.horizon-panel-files`).
    #[must_use]
    pub fn home_dir(&self) -> Option<&Path> {
        self.0.home_dir.as_deref()
    }

    /// Home node identifier.
    #[must_use]
    pub fn node_id(&self) -> &str {
        &self.0.node_id
    }

    /// Panel identifier (`panel.local_id` / `panel_id`).
    #[must_use]
    pub fn panel_id(&self) -> &str {
        &self.0.panel_id
    }

    /// Expected Unix UID owning the upload folder and file.
    #[must_use]
    pub fn expected_uid(&self) -> u32 {
        self.0.expected_uid
    }

    pub(crate) fn matches_policy(&self, policy: &PanelFilePolicy, node_id: &str, panel_id: &str) -> bool {
        self.0.upload_root == policy.upload_dir
            && self.0.home_dir == policy.home_dir
            && self.0.node_id == node_id
            && self.0.panel_id == panel_id
            && self.0.expected_uid == policy.expected_uid
    }
}

pub(super) enum UploadResolution {
    /// The path targeted this panel's own upload folder (proved by opened
    /// directory identity) and resolved or failed with a typed error inside it.
    Matched(Result<OpenedAsset, AssetResolveError>),
    /// The path entered a private upload tree without targeting a complete
    /// upload of this panel and must be refused across every root branch.
    RefusedPrivateTree,
    /// The path did not target this panel's own upload folder.
    Outside,
}

struct OpenedOwnPanel {
    folder: OpenedPanelFolder,
    id: DirIdentity,
}

impl OpenedOwnPanel {
    fn from_folder(folder: OpenedPanelFolder) -> Option<Self> {
        let id = DirIdentity::from_file(&folder.dir).ok()?;
        Some(Self { folder, id })
    }
}

pub(super) fn try_open_upload_asset(
    raw: &str,
    trailing_sep: bool,
    roots: &ConversationAssetRoots,
    home_dir: Option<&Path>,
    private_trees: &PrivateUploadTrees,
    before_final_open: Option<&dyn Fn()>,
) -> UploadResolution {
    let Some(scope) = &roots.panel_upload else {
        return UploadResolution::Outside;
    };
    let upload_home = scope.home_dir().or(home_dir);
    let Some(candidate) = build_absolute_upload_candidate(raw, upload_home) else {
        return UploadResolution::Outside;
    };
    if has_parent_dir_component(&candidate) {
        return UploadResolution::Outside;
    }

    let normals: Vec<&OsStr> = candidate
        .components()
        .filter_map(|c| match c {
            Component::Normal(seg) => Some(seg),
            _ => None,
        })
        .collect();
    let Some((&leaf_name, parent_segments)) = normals.split_last() else {
        return UploadResolution::Outside;
    };

    let (Ok(node_dir), Ok(panel_dir)) = (
        node_folder(scope.node_id()),
        panel_folder(scope.node_id(), scope.panel_id()),
    ) else {
        return UploadResolution::Outside;
    };

    let own_cache = scope
        .upload_root()
        .and_then(|root| open_existing_panel_folder_for_uid(root, [&node_dir, &panel_dir], scope.expected_uid()).ok())
        .and_then(OpenedOwnPanel::from_folder);
    let own_old = scope
        .home_dir()
        .and_then(|home| open_existing_old_panel_folder_for_uid(home, &panel_dir, scope.expected_uid()).ok())
        .and_then(OpenedOwnPanel::from_folder);

    if own_cache.is_none() && own_old.is_none() {
        return UploadResolution::Outside;
    }

    let mut allowed_ancestors = Vec::new();
    for own in own_cache.iter().chain(own_old.iter()) {
        for &pair in &own.folder.ancestor_ids {
            let id = DirIdentity::from_pair(pair);
            if !allowed_ancestors.contains(&id) {
                allowed_ancestors.push(id);
            }
        }
    }

    let (opened_parent_id, entered_private_tree) =
        match walk_own_upload_parent(parent_segments, private_trees, &allowed_ancestors) {
            ParentWalk::Opened {
                id,
                entered_private_tree,
            } => (id, entered_private_tree),
            ParentWalk::RefusedPrivateTree => return UploadResolution::RefusedPrivateTree,
            ParentWalk::Outside => return UploadResolution::Outside,
        };

    let matched_own = own_cache
        .as_ref()
        .filter(|own| own.id == opened_parent_id)
        .or_else(|| own_old.as_ref().filter(|own| own.id == opened_parent_id));
    let Some(own) = matched_own else {
        return if entered_private_tree {
            UploadResolution::RefusedPrivateTree
        } else {
            UploadResolution::Outside
        };
    };

    if !leaf_name.to_str().is_some_and(is_upload_name) {
        return UploadResolution::RefusedPrivateTree;
    }
    if trailing_sep {
        return UploadResolution::Matched(Err(AssetResolveError::NotRegularFile));
    }

    UploadResolution::Matched(open_private_leaf(
        &own.folder.dir,
        &own.folder.canonical_path,
        leaf_name,
        scope.expected_uid(),
        roots.max_bytes,
        before_final_open,
    ))
}

fn build_absolute_upload_candidate(raw: &str, home_dir: Option<&Path>) -> Option<PathBuf> {
    if raw == "~" {
        return None;
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        if rest.is_empty() {
            return None;
        }
        return Some(home_dir?.join(rest));
    }
    if raw.starts_with('~') {
        return None;
    }
    let path = Path::new(raw);
    path.is_absolute().then(|| path.to_path_buf())
}

fn has_parent_dir_component(path: &Path) -> bool {
    path.components().any(|c| matches!(c, Component::ParentDir))
}

pub(super) fn open_private_leaf(
    dir: &File,
    canon_panel_dir: &Path,
    name: &OsStr,
    expected_uid: u32,
    max_bytes: u64,
    before_final_open: Option<&dyn Fn()>,
) -> Result<OpenedAsset, AssetResolveError> {
    let st = statat(dir, name, AtFlags::SYMLINK_NOFOLLOW).map_err(map_walk_errno)?;
    match FileType::from_raw_mode(st.st_mode) {
        FileType::RegularFile => {}
        FileType::Symlink => return Err(AssetResolveError::OutsideAllowedRoots),
        _ => return Err(AssetResolveError::NotRegularFile),
    }
    if st.st_uid != expected_uid {
        return Err(AssetResolveError::OutsideAllowedRoots);
    }
    let pre_len = u64::try_from(st.st_size).map_err(|_| AssetResolveError::OutsideAllowedRoots)?;
    if pre_len > max_bytes {
        return Err(AssetResolveError::TooLarge {
            bytes: pre_len,
            max_bytes,
        });
    }
    if let Some(hook) = before_final_open {
        hook();
    }
    let file_fd = openat(
        dir,
        name,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    )
    .map_err(map_walk_errno)?;
    let file_st = fstat(&file_fd).map_err(map_walk_errno)?;
    if FileType::from_raw_mode(file_st.st_mode) != FileType::RegularFile {
        return Err(AssetResolveError::NotRegularFile);
    }
    if file_st.st_dev != st.st_dev || file_st.st_ino != st.st_ino {
        return Err(AssetResolveError::OutsideAllowedRoots);
    }
    let file = File::from(file_fd);
    let meta = file.metadata().map_err(|_| AssetResolveError::OutsideAllowedRoots)?;
    if !meta.file_type().is_file() || meta.uid() != expected_uid {
        return Err(AssetResolveError::OutsideAllowedRoots);
    }
    let byte_len = meta.len();
    if byte_len > max_bytes {
        return Err(AssetResolveError::TooLarge {
            bytes: byte_len,
            max_bytes,
        });
    }
    Ok(OpenedAsset {
        resolved: ResolvedAsset {
            canonical_path: canon_panel_dir.join(name),
            byte_len,
        },
        file,
        own_private_file: true,
    })
}

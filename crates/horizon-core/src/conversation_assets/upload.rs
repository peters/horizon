//! Panel-scoped Device Sync upload root resolution for conversation image embeds.
//!
//! Shares the exact upload folder layout, panel digest, and complete-upload name
//! rules of [`crate::sync::panel_upload`] so a panel may read complete picture
//! uploads from its own private upload folder (cache or legacy) and never from
//! any other panel's upload folder, unfinished `.part` files, `..` paths, or
//! symlinks.

use std::ffi::OsStr;
use std::fs::File;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use rustix::fs::{AtFlags, FileType, Mode, OFlags, fstat, openat, statat};
use rustix::io::Errno;
use rustix::process::getuid;

use super::{AssetResolveError, ConversationAssetRoots, OpenedAsset, ResolvedAsset};
use crate::sync::PanelFilePolicy;
use crate::sync::panel_upload::{
    OLD_UPLOADS, expected_panel_folder, expected_upload_root, is_upload_name, node_folder,
    open_existing_old_panel_folder_for_uid, open_existing_panel_folder_for_uid, panel_folder, upload_root,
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
    /// The path targeted this panel's own upload folder and resolved (or failed
    /// with a typed error inside it).
    Matched(Result<OpenedAsset, AssetResolveError>),
    /// The path targeted a private upload tree outside this panel's own
    /// complete uploads and must be refused across every root branch.
    RefusedPrivateTree,
    /// The path did not target a private upload tree.
    Outside,
}

enum UploadTree<'a> {
    Cache(&'a OsStr),
    Old(&'a OsStr),
}

pub(super) fn try_open_upload_asset(
    raw: &str,
    trailing_sep: bool,
    roots: &ConversationAssetRoots,
    home_dir: Option<&Path>,
    before_final_open: Option<&dyn Fn()>,
) -> UploadResolution {
    let upload_home = roots
        .panel_upload
        .as_ref()
        .and_then(PanelUploadScope::home_dir)
        .or(home_dir);
    let Some((candidate, relative_to_cwd)) = build_upload_candidate(raw, roots.panel_cwd.as_deref(), upload_home)
    else {
        return UploadResolution::Outside;
    };

    let (cache_root, old_root) = effective_tree_roots(roots.panel_upload.as_ref(), home_dir);
    let prefixes = tree_prefixes(cache_root.as_deref(), old_root.as_deref());
    let lexically_enters_tree = prefixes.iter().any(|prefix| candidate.starts_with(prefix))
        || (has_parent_dir_component(&candidate)
            && lexical_normalize(&candidate).is_some_and(|norm| prefixes.iter().any(|p| norm.starts_with(p))));
    if !lexically_enters_tree {
        return UploadResolution::Outside;
    }

    // Relative paths and any `..` segment never grant access inside private upload trees.
    if relative_to_cwd || has_parent_dir_component(&candidate) {
        return UploadResolution::RefusedPrivateTree;
    }

    let Some(scope) = &roots.panel_upload else {
        return UploadResolution::RefusedPrivateTree;
    };
    let (Ok(node_dir), Ok(panel_dir)) = (
        node_folder(scope.node_id()),
        panel_folder(scope.node_id(), scope.panel_id()),
    ) else {
        return UploadResolution::RefusedPrivateTree;
    };

    let matched = match_own_upload_leaf(
        &candidate,
        cache_root.as_deref(),
        old_root.as_deref(),
        scope.home_dir(),
        &node_dir,
        &panel_dir,
    );
    let Some(tree) = matched else {
        return UploadResolution::RefusedPrivateTree;
    };
    let leaf_name = match tree {
        UploadTree::Cache(name) | UploadTree::Old(name) => name,
    };
    if !leaf_name.to_str().is_some_and(is_upload_name) {
        return UploadResolution::RefusedPrivateTree;
    }
    if trailing_sep {
        return UploadResolution::Matched(Err(AssetResolveError::NotRegularFile));
    }

    let open_dir = match tree {
        UploadTree::Cache(_) => {
            let Some(root) = cache_root.as_deref() else {
                return UploadResolution::RefusedPrivateTree;
            };
            open_existing_panel_folder_for_uid(root, [&node_dir, &panel_dir], scope.expected_uid())
        }
        UploadTree::Old(_) => {
            let Some(home) = scope.home_dir() else {
                return UploadResolution::RefusedPrivateTree;
            };
            open_existing_old_panel_folder_for_uid(home, &panel_dir, scope.expected_uid())
        }
    };
    let (dir_fd, canon_panel_dir) = match open_dir {
        Ok(opened) => opened,
        Err(Errno::NOENT) => return UploadResolution::Matched(Err(AssetResolveError::Missing)),
        Err(_) => return UploadResolution::Matched(Err(AssetResolveError::OutsideAllowedRoots)),
    };

    UploadResolution::Matched(open_verified_upload_leaf(
        &dir_fd,
        &canon_panel_dir,
        leaf_name,
        scope.expected_uid(),
        roots.max_bytes,
        before_final_open,
    ))
}

/// Return `true` when `canon_path` lies inside any private Device Sync upload tree.
///
/// Used as a post-walk guard so `panel_cwd`, `agent_output_dirs`, `attached_files`,
/// and `agent_sent_files` can never bypass panel upload isolation (for example when
/// a panel's launch directory is `$HOME`).
pub(super) fn is_inside_private_upload_tree(
    canon_path: &Path,
    roots: &ConversationAssetRoots,
    home_dir: Option<&Path>,
) -> bool {
    let (cache_root, old_root) = effective_tree_roots(roots.panel_upload.as_ref(), home_dir);
    let prefixes = tree_prefixes(cache_root.as_deref(), old_root.as_deref());
    prefixes.iter().any(|prefix| canon_path.starts_with(prefix))
}

fn build_upload_candidate(raw: &str, panel_cwd: Option<&Path>, home_dir: Option<&Path>) -> Option<(PathBuf, bool)> {
    if raw == "~" {
        return None;
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        if rest.is_empty() {
            return None;
        }
        return Some((home_dir?.join(rest), false));
    }
    if raw.starts_with('~') {
        return None;
    }
    let path = Path::new(raw);
    if path.is_absolute() {
        return Some((path.to_path_buf(), false));
    }
    Some((panel_cwd?.join(path), true))
}

fn effective_tree_roots(
    scope: Option<&PanelUploadScope>,
    home_dir: Option<&Path>,
) -> (Option<PathBuf>, Option<PathBuf>) {
    if let Some(scope) = scope {
        return (
            scope.upload_root().map(Path::to_path_buf),
            scope.home_dir().map(|h| h.join(OLD_UPLOADS)),
        );
    }
    let cache = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from);
    (
        home_dir.map(|home| upload_root(home, cache)),
        home_dir.map(|home| home.join(OLD_UPLOADS)),
    )
}

fn push_unique(out: &mut Vec<PathBuf>, candidate: PathBuf) {
    if !out.contains(&candidate) {
        out.push(candidate);
    }
}

fn tree_prefixes(cache_root: Option<&Path>, old_root: Option<&Path>) -> Vec<PathBuf> {
    let mut prefixes = Vec::new();
    if let Some(root) = cache_root {
        push_unique(&mut prefixes, root.to_path_buf());
        if let Some(expected) = expected_upload_root(root) {
            push_unique(&mut prefixes, expected);
        }
        if let Ok(canon) = std::fs::canonicalize(root) {
            push_unique(&mut prefixes, canon);
        }
    }
    if let Some(old) = old_root {
        push_unique(&mut prefixes, old.to_path_buf());
        if let Some(home) = old.parent()
            && let Ok(canon_home) = std::fs::canonicalize(home)
        {
            push_unique(&mut prefixes, canon_home.join(OLD_UPLOADS));
        }
        if let Ok(canon) = std::fs::canonicalize(old) {
            push_unique(&mut prefixes, canon);
        }
    }
    prefixes
}

fn match_own_upload_leaf<'a>(
    candidate: &'a Path,
    cache_root: Option<&Path>,
    old_root: Option<&Path>,
    home_dir: Option<&Path>,
    node_dir: &str,
    panel_dir: &str,
) -> Option<UploadTree<'a>> {
    if let Some(root) = cache_root {
        let mut bases = vec![root.join(node_dir).join(panel_dir)];
        if let Some(expected) = expected_panel_folder(root, [node_dir, panel_dir]) {
            push_unique(&mut bases, expected);
        }
        if let Ok(canon_root) = std::fs::canonicalize(root) {
            push_unique(&mut bases, canon_root.join(node_dir).join(panel_dir));
        }
        if let Some(name) = single_child_name(candidate, &bases) {
            return Some(UploadTree::Cache(name));
        }
    }
    if let Some(old) = old_root {
        let mut bases = vec![old.join(panel_dir)];
        if let Some(home) = home_dir
            && let Ok(canon_home) = std::fs::canonicalize(home)
        {
            push_unique(&mut bases, canon_home.join(OLD_UPLOADS).join(panel_dir));
        }
        if let Ok(canon_old) = std::fs::canonicalize(old) {
            push_unique(&mut bases, canon_old.join(panel_dir));
        }
        if let Some(name) = single_child_name(candidate, &bases) {
            return Some(UploadTree::Old(name));
        }
    }
    None
}

fn single_child_name<'a>(candidate: &'a Path, bases: &[PathBuf]) -> Option<&'a OsStr> {
    for base in bases {
        let Ok(rel) = candidate.strip_prefix(base) else {
            continue;
        };
        let mut normals = rel.components().filter(|c| !matches!(c, Component::CurDir));
        if let Some(Component::Normal(name)) = normals.next()
            && normals.next().is_none()
        {
            return Some(name);
        }
    }
    None
}

fn has_parent_dir_component(path: &Path) -> bool {
    path.components().any(|c| matches!(c, Component::ParentDir))
}

fn lexical_normalize(path: &Path) -> Option<PathBuf> {
    let mut parts: Vec<Component<'_>> = Vec::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => match parts.last() {
                Some(Component::Normal(_)) => {
                    parts.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => return None,
            },
            other => parts.push(other),
        }
    }
    let mut out = PathBuf::new();
    for part in parts {
        out.push(part.as_os_str());
    }
    Some(out)
}

fn map_upload_errno(err: Errno) -> AssetResolveError {
    match err {
        Errno::NOENT => AssetResolveError::Missing,
        Errno::NOTDIR => AssetResolveError::NotRegularFile,
        Errno::NAMETOOLONG | Errno::INVAL => AssetResolveError::InvalidSyntax,
        _ => AssetResolveError::OutsideAllowedRoots,
    }
}

fn open_verified_upload_leaf(
    dir_fd: &rustix::fd::OwnedFd,
    canon_panel_dir: &Path,
    name: &OsStr,
    expected_uid: u32,
    max_bytes: u64,
    before_final_open: Option<&dyn Fn()>,
) -> Result<OpenedAsset, AssetResolveError> {
    let st = statat(dir_fd, name, AtFlags::SYMLINK_NOFOLLOW).map_err(map_upload_errno)?;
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
        dir_fd,
        name,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    )
    .map_err(map_upload_errno)?;
    let file_st = fstat(&file_fd).map_err(map_upload_errno)?;
    if FileType::from_raw_mode(file_st.st_mode) != FileType::RegularFile {
        return Err(AssetResolveError::NotRegularFile);
    }
    if file_st.st_dev != st.st_dev || file_st.st_ino != st.st_ino || file_st.st_uid != expected_uid {
        return Err(AssetResolveError::OutsideAllowedRoots);
    }
    let byte_len = u64::try_from(file_st.st_size).map_err(|_| AssetResolveError::OutsideAllowedRoots)?;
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
        file: File::from(file_fd),
    })
}

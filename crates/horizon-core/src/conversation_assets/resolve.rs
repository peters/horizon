//! Root-confined component-by-component asset resolution without existence oracles or TOCTOU.
//!
//! Every candidate path is walked one component at a time starting from an already-canonicalized
//! allowed root directory. On Unix, each directory step and the final regular-file open use
//! `openat`/`statat`/`readlinkat` with `O_NOFOLLOW` and `fstat` handle verification. No
//! filesystem call ever touches a path outside an allowed source; the moment any component or
//! symlink target leaves the allowed source, is absolute, or exceeds [`MAX_SYMLINK_HOPS`], the
//! resolver returns [`AssetResolveError::OutsideAllowedRoots`].

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs::File;
#[cfg(not(unix))]
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use horizon_conversation::{AssetRef, DocumentLimits, is_forbidden_asset_char, is_network_or_url_ref};

#[cfg(all(test, unix))]
use super::dir_identity::DirIdentity;
use super::dir_identity::{
    PrivateUploadTrees, map_walk_errno, open_confined_root_unix, open_dir_following_symlinks_refusing_private_trees,
    open_verified_dir_unix,
};
use super::kept::open_kept_picture;
use super::places::try_open_place_picture;
use super::upload::{UploadResolution, try_open_upload_asset};
use super::{AssetResolveError, ConversationAssetRoots, OpenedAsset, ResolvedAsset};

/// Maximum number of relative symlink hops followed inside one allowed root.
pub const MAX_SYMLINK_HOPS: usize = 16;

/// Hard bound on queued path components during symlink expansion.
const MAX_WALK_COMPONENTS: usize = 256;

#[derive(Clone, Debug)]
enum WalkComponent {
    CurDir,
    ParentDir,
    Normal(OsString),
}

#[derive(Clone, Debug)]
struct CandidatePath {
    path: PathBuf,
    relative_to_cwd: bool,
}

/// Resolve `asset` to a real regular file inside `roots`.
///
/// Never performs network I/O, never touches paths outside the allowed sources, and
/// never opens special files (such as FIFOs or devices).
///
/// # Errors
/// Returns [`AssetResolveError`] when syntax validation, root confinement, regular-file
/// checks, or the byte-size cap fails.
pub fn resolve_asset(asset: &AssetRef, roots: &ConversationAssetRoots) -> Result<ResolvedAsset, AssetResolveError> {
    open_resolved_asset(asset, roots).map(|opened| opened.resolved)
}

/// Resolve `asset` inside `roots` for launching the system file viewer (**Open**).
///
/// Enforces every trust-boundary rule (syntax, no URLs or network paths, root
/// confinement, symlink safety, regular file only, and handle verification) without
/// applying the in-memory image decode size cap so oversized images and unknown-kind
/// files inside allowed sources can still be opened externally.
///
/// # Errors
/// Returns [`AssetResolveError`] when syntax validation, root confinement, or
/// regular-file checks fail.
pub fn resolve_asset_for_open(
    asset: &AssetRef,
    roots: &ConversationAssetRoots,
) -> Result<ResolvedAsset, AssetResolveError> {
    let mut open_roots = roots.clone();
    open_roots.max_bytes = u64::MAX;
    open_resolved_asset(asset, &open_roots).map(|opened| opened.resolved)
}

/// Resolve `asset` inside `roots` and return the verified open [`File`] handle obtained
/// through the same confined walk, preventing time-of-check to time-of-use swaps.
///
/// # Errors
/// Returns [`AssetResolveError`] when syntax validation, root confinement, regular-file
/// checks, handle verification, or the byte-size cap fails.
pub fn open_resolved_asset(asset: &AssetRef, roots: &ConversationAssetRoots) -> Result<OpenedAsset, AssetResolveError> {
    let home = crate::user_home_dir();
    open_resolved_asset_with_home(asset, roots, home.as_deref(), None)
}

#[cfg(test)]
pub(super) fn resolve_asset_with_home(
    asset: &AssetRef,
    roots: &ConversationAssetRoots,
    home_dir: Option<&Path>,
) -> Result<ResolvedAsset, AssetResolveError> {
    open_resolved_asset_with_home(asset, roots, home_dir, None).map(|opened| opened.resolved)
}

#[cfg(test)]
pub(super) fn open_resolved_asset_with_hook(
    asset: &AssetRef,
    roots: &ConversationAssetRoots,
    home_dir: Option<&Path>,
    before_final_open: &dyn Fn(),
) -> Result<OpenedAsset, AssetResolveError> {
    open_resolved_asset_with_home(asset, roots, home_dir, Some(before_final_open))
}

#[cfg(all(test, unix))]
pub(super) fn resolve_asset_with_extra_private_dir(
    asset: &AssetRef,
    roots: &ConversationAssetRoots,
    home_dir: Option<&Path>,
    extra_private_dir: &Path,
) -> Result<ResolvedAsset, AssetResolveError> {
    let handle = File::open(extra_private_dir).map_err(|_| AssetResolveError::OutsideAllowedRoots)?;
    let extra_id = DirIdentity::from_file(&handle)?;
    let private_trees = PrivateUploadTrees::open(roots.panel_upload.as_ref(), home_dir).with_extra_id(extra_id);
    open_resolved_asset_inner(asset, roots, home_dir, &private_trees, None).map(|opened| opened.resolved)
}

pub(super) fn open_resolved_asset_with_home(
    asset: &AssetRef,
    roots: &ConversationAssetRoots,
    home_dir: Option<&Path>,
    before_final_open: Option<&dyn Fn()>,
) -> Result<OpenedAsset, AssetResolveError> {
    let private_trees = PrivateUploadTrees::open(roots.panel_upload.as_ref(), home_dir);
    open_resolved_asset_inner(asset, roots, home_dir, &private_trees, before_final_open)
}

fn open_resolved_asset_inner(
    asset: &AssetRef,
    roots: &ConversationAssetRoots,
    home_dir: Option<&Path>,
    private_trees: &PrivateUploadTrees,
    before_final_open: Option<&dyn Fn()>,
) -> Result<OpenedAsset, AssetResolveError> {
    let raw = asset.as_str();
    if raw.is_empty() || raw.len() > DocumentLimits::MAX_ASSET_REF_BYTES {
        return Err(AssetResolveError::InvalidSyntax);
    }
    if raw.chars().any(is_forbidden_asset_char) {
        return Err(AssetResolveError::InvalidSyntax);
    }
    if is_network_or_url_ref(raw) {
        return Err(AssetResolveError::NetworkOrUrlRefused);
    }

    let trailing_sep = raw.ends_with('/') || raw.ends_with('\\');

    // 0. Private Device Sync upload trees: allow complete uploads of THIS panel only
    // (proved by opened directory identity), and refuse every other path that enters
    // a private upload tree across all root branches.
    match try_open_upload_asset(raw, trailing_sep, roots, home_dir, private_trees, before_final_open) {
        UploadResolution::Matched(result) => return result,
        UploadResolution::RefusedPrivateTree => return Err(AssetResolveError::OutsideAllowedRoots),
        UploadResolution::Outside => {}
    }

    let candidate = build_candidate_path(raw, roots, home_dir)?;
    let mut best_err: Option<AssetResolveError> = None;

    // 1. `panel_cwd` directory root.
    if let Some(result) = try_open_cwd_asset(raw, &candidate, roots, trailing_sep, private_trees, before_final_open) {
        match result {
            Ok(opened) => return Ok(opened),
            Err(err) => merge_error(&mut best_err, err),
        }
    }

    // 2. `agent_output_dirs` directory roots.
    for dir in &roots.agent_output_dirs {
        let Ok(canon_dir) = std::fs::canonicalize(dir) else {
            continue;
        };
        let rel = strip_dir_prefix_without_io(&candidate.path, dir)
            .or_else(|| strip_dir_prefix_without_io(&candidate.path, &canon_dir));
        let Some(rel) = rel else {
            continue;
        };
        match walk_confined_in_dir(
            &canon_dir,
            rel,
            trailing_sep,
            roots.max_bytes,
            private_trees,
            before_final_open,
        ) {
            Ok(opened) => return Ok(opened),
            Err(err) => merge_error(&mut best_err, err),
        }
    }

    // 3. `attached_files` single-file sources (confined to each attached file's canonical parent).
    if let Some(opened) = try_open_attached_asset(
        &candidate.path,
        roots,
        trailing_sep,
        private_trees,
        before_final_open,
        &mut best_err,
    ) {
        return Ok(opened);
    }

    // 4. `agent_sent_files` single-file sources (confined to the sent file's opened parent).
    let is_agent_sent = is_lexically_agent_sent_file(&candidate.path, roots, home_dir);
    if is_agent_sent && let (Some(parent), Some(name)) = (candidate.path.parent(), candidate.path.file_name()) {
        match open_agent_sent_file(
            parent,
            name,
            trailing_sep,
            roots.max_bytes,
            private_trees,
            before_final_open,
        ) {
            Ok(opened) => return Ok(opened),
            Err(err) => merge_error(&mut best_err, err),
        }
    }

    // 5. `places`: a picture where the panel file preview of this panel serves files.
    if let Some(result) = try_open_place_picture(raw, roots, private_trees, before_final_open) {
        match result {
            Ok(opened) => return Ok(opened),
            Err(err) => merge_error(&mut best_err, err),
        }
    }

    // 6. The kept copy of a picture that the agent sent, only when the original has no file.
    let err = best_err.unwrap_or(AssetResolveError::OutsideAllowedRoots);
    if err == AssetResolveError::Missing
        && is_agent_sent
        && !trailing_sep
        && let Some(scope) = roots.panel_upload.as_ref()
        && let Some(copy) = open_kept_picture(&candidate.path, scope, roots.max_bytes)
    {
        return Ok(copy);
    }
    Err(err)
}

fn try_open_cwd_asset(
    raw: &str,
    candidate: &CandidatePath,
    roots: &ConversationAssetRoots,
    trailing_sep: bool,
    private_trees: &PrivateUploadTrees,
    before_final_open: Option<&dyn Fn()>,
) -> Option<Result<OpenedAsset, AssetResolveError>> {
    let cwd = roots.panel_cwd.as_deref()?;
    let rel = if candidate.relative_to_cwd {
        Some(Path::new(raw))
    } else {
        strip_dir_prefix_without_io(&candidate.path, cwd)
    };
    if let Some(rel) = rel {
        let canon_cwd = std::fs::canonicalize(cwd).ok()?;
        return Some(walk_confined_in_dir(
            &canon_cwd,
            rel,
            trailing_sep,
            roots.max_bytes,
            private_trees,
            before_final_open,
        ));
    }
    let canon_cwd = std::fs::canonicalize(cwd).ok()?;
    let rel = strip_dir_prefix_without_io(&candidate.path, &canon_cwd)?;
    Some(walk_confined_in_dir(
        &canon_cwd,
        rel,
        trailing_sep,
        roots.max_bytes,
        private_trees,
        before_final_open,
    ))
}

fn try_open_attached_asset(
    candidate_path: &Path,
    roots: &ConversationAssetRoots,
    trailing_sep: bool,
    private_trees: &PrivateUploadTrees,
    before_final_open: Option<&dyn Fn()>,
    best_err: &mut Option<AssetResolveError>,
) -> Option<OpenedAsset> {
    if has_parent_dir_component(candidate_path) {
        return None;
    }
    for attached in &roots.attached_files {
        if has_parent_dir_component(attached) {
            continue;
        }
        let (Some(parent), Some(name)) = (attached.parent(), attached.file_name()) else {
            continue;
        };
        let Ok(canon_parent) = std::fs::canonicalize(parent) else {
            continue;
        };
        if matches_single_file(candidate_path, parent, &canon_parent, name) {
            match walk_confined_in_dir(
                &canon_parent,
                Path::new(name),
                trailing_sep,
                roots.max_bytes,
                private_trees,
                before_final_open,
            ) {
                Ok(opened) => return Some(opened),
                Err(err) => merge_error(best_err, err),
            }
        }
    }
    None
}

#[cfg(unix)]
fn open_agent_sent_file(
    parent: &Path,
    name: &std::ffi::OsStr,
    trailing_sep: bool,
    max_bytes: u64,
    private_trees: &PrivateUploadTrees,
    before_final_open: Option<&dyn Fn()>,
) -> Result<OpenedAsset, AssetResolveError> {
    let (parent_dir, canon_parent) = open_dir_following_symlinks_refusing_private_trees(parent, private_trees)?;
    walk_confined_in_dir_from_fd(
        parent_dir,
        &canon_parent,
        Path::new(name),
        trailing_sep,
        max_bytes,
        private_trees,
        before_final_open,
    )
}

#[cfg(not(unix))]
fn open_agent_sent_file(
    parent: &Path,
    name: &std::ffi::OsStr,
    trailing_sep: bool,
    max_bytes: u64,
    private_trees: &PrivateUploadTrees,
    before_final_open: Option<&dyn Fn()>,
) -> Result<OpenedAsset, AssetResolveError> {
    let canon_parent = std::fs::canonicalize(parent).map_err(|err| map_std_io_error(&err))?;
    walk_confined_in_dir(
        &canon_parent,
        Path::new(name),
        trailing_sep,
        max_bytes,
        private_trees,
        before_final_open,
    )
}

fn error_priority(err: AssetResolveError) -> u8 {
    match err {
        AssetResolveError::TooLarge { .. } => 5,
        AssetResolveError::NotRegularFile => 4,
        AssetResolveError::Missing => 3,
        AssetResolveError::InvalidSyntax => 2,
        AssetResolveError::OutsideAllowedRoots
        | AssetResolveError::NetworkOrUrlRefused
        | AssetResolveError::Unreadable => 1,
    }
}

fn merge_error(best: &mut Option<AssetResolveError>, next: AssetResolveError) {
    match best {
        None => *best = Some(next),
        Some(prev) if error_priority(next) > error_priority(*prev) => *best = Some(next),
        Some(_) => {}
    }
}

fn build_candidate_path(
    raw: &str,
    roots: &ConversationAssetRoots,
    home_dir: Option<&Path>,
) -> Result<CandidatePath, AssetResolveError> {
    if let Some(rest) = raw.strip_prefix("~/") {
        let Some(home) = home_dir else {
            return Err(AssetResolveError::OutsideAllowedRoots);
        };
        if rest.is_empty() {
            return Err(AssetResolveError::InvalidSyntax);
        }
        return Ok(CandidatePath {
            path: home.join(rest),
            relative_to_cwd: false,
        });
    }
    if raw.starts_with('~') {
        return Err(AssetResolveError::OutsideAllowedRoots);
    }

    let path = Path::new(raw);
    if path.is_absolute() {
        return Ok(CandidatePath {
            path: path.to_path_buf(),
            relative_to_cwd: false,
        });
    }

    let Some(cwd) = &roots.panel_cwd else {
        return Err(AssetResolveError::OutsideAllowedRoots);
    };
    Ok(CandidatePath {
        path: cwd.join(path),
        relative_to_cwd: true,
    })
}

fn strip_dir_prefix_without_io<'a>(candidate: &'a Path, base: &Path) -> Option<&'a Path> {
    candidate.strip_prefix(base).ok()
}

fn has_parent_dir_component(path: &Path) -> bool {
    path.components().any(|c| matches!(c, Component::ParentDir))
}

fn matches_single_file(candidate: &Path, parent: &Path, canon_parent: &Path, file_name: &std::ffi::OsStr) -> bool {
    let check = |base: &Path| {
        let Ok(rel) = candidate.strip_prefix(base) else {
            return false;
        };
        let mut normals = rel.components().filter(|c| !matches!(c, Component::CurDir));
        matches!(normals.next(), Some(Component::Normal(n)) if n == file_name) && normals.next().is_none()
    };
    check(parent) || check(canon_parent)
}

fn same_components_no_parent_dir(a: &Path, b: &Path) -> bool {
    if has_parent_dir_component(a) || has_parent_dir_component(b) {
        return false;
    }
    let a_comps = a.components().filter(|c| !matches!(c, Component::CurDir));
    let b_comps = b.components().filter(|c| !matches!(c, Component::CurDir));
    a_comps.eq(b_comps)
}

fn is_lexically_agent_sent_file(candidate: &Path, roots: &ConversationAssetRoots, home_dir: Option<&Path>) -> bool {
    if roots.agent_sent_files.is_empty() || has_parent_dir_component(candidate) || candidate.parent().is_none() {
        return false;
    }
    for sent in &roots.agent_sent_files {
        let raw = sent.as_str();
        if raw.is_empty()
            || raw.len() > DocumentLimits::MAX_ASSET_REF_BYTES
            || raw.chars().any(is_forbidden_asset_char)
            || is_network_or_url_ref(raw)
        {
            continue;
        }
        let Ok(sent_candidate) = build_candidate_path(raw, roots, home_dir) else {
            continue;
        };
        if same_components_no_parent_dir(&sent_candidate.path, candidate) {
            return true;
        }
    }
    false
}

fn push_front_path(pending: &mut VecDeque<WalkComponent>, path: &Path) -> Result<(), AssetResolveError> {
    let mut added = Vec::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => added.push(WalkComponent::CurDir),
            Component::ParentDir => added.push(WalkComponent::ParentDir),
            Component::Normal(name) => added.push(WalkComponent::Normal(name.to_os_string())),
            Component::RootDir | Component::Prefix(_) => return Err(AssetResolveError::OutsideAllowedRoots),
        }
    }
    if pending.len().saturating_add(added.len()) > MAX_WALK_COMPONENTS {
        return Err(AssetResolveError::OutsideAllowedRoots);
    }
    for comp in added.into_iter().rev() {
        pending.push_front(comp);
    }
    Ok(())
}

fn remaining_escapes_root(start_depth: usize, pending: &VecDeque<WalkComponent>) -> bool {
    let mut depth = start_depth;
    for comp in pending {
        match comp {
            WalkComponent::CurDir => {}
            WalkComponent::Normal(_) => depth = depth.saturating_add(1),
            WalkComponent::ParentDir => {
                if depth == 0 {
                    return true;
                }
                depth -= 1;
            }
        }
    }
    false
}

#[cfg(not(unix))]
fn map_std_io_error(err: &std::io::Error) -> AssetResolveError {
    match err.kind() {
        ErrorKind::NotFound => AssetResolveError::Missing,
        ErrorKind::NotADirectory => AssetResolveError::NotRegularFile,
        ErrorKind::InvalidFilename | ErrorKind::InvalidInput => AssetResolveError::InvalidSyntax,
        _ => AssetResolveError::OutsideAllowedRoots,
    }
}

#[cfg(unix)]
pub(super) fn walk_confined_in_dir(
    canon_root: &Path,
    rel: &Path,
    trailing_sep: bool,
    max_bytes: u64,
    private_trees: &PrivateUploadTrees,
    before_final_open: Option<&dyn Fn()>,
) -> Result<OpenedAsset, AssetResolveError> {
    let root_dir = open_confined_root_unix(canon_root, private_trees)?;
    walk_confined_in_dir_from_fd(
        root_dir,
        canon_root,
        rel,
        trailing_sep,
        max_bytes,
        private_trees,
        before_final_open,
    )
}

#[cfg(unix)]
fn walk_confined_in_dir_from_fd(
    root_dir: File,
    canon_root: &Path,
    rel: &Path,
    trailing_sep: bool,
    max_bytes: u64,
    private_trees: &PrivateUploadTrees,
    before_final_open: Option<&dyn Fn()>,
) -> Result<OpenedAsset, AssetResolveError> {
    use rustix::fs::{AtFlags, FileType, statat};
    use rustix::io::Errno;

    let mut dir_stack = vec![root_dir];
    let mut name_stack: Vec<OsString> = Vec::new();
    let mut pending = VecDeque::new();
    let mut must_be_dir = trailing_sep;
    let mut hops: usize = 0;

    push_front_path(&mut pending, rel)?;

    while let Some(comp) = pending.pop_front() {
        match comp {
            WalkComponent::CurDir => {}
            WalkComponent::ParentDir => {
                if name_stack.is_empty() {
                    return Err(AssetResolveError::OutsideAllowedRoots);
                }
                name_stack.pop();
                dir_stack.pop();
            }
            WalkComponent::Normal(name) => {
                let Some(cur_dir) = dir_stack.last() else {
                    return Err(AssetResolveError::OutsideAllowedRoots);
                };
                let st = match statat(cur_dir, name.as_os_str(), AtFlags::SYMLINK_NOFOLLOW) {
                    Ok(st) => st,
                    Err(Errno::NOENT) => {
                        if remaining_escapes_root(name_stack.len().saturating_add(1), &pending) {
                            return Err(AssetResolveError::OutsideAllowedRoots);
                        }
                        return Err(AssetResolveError::Missing);
                    }
                    Err(err) => return Err(map_walk_errno(err)),
                };

                match FileType::from_raw_mode(st.st_mode) {
                    FileType::Symlink => {
                        expand_symlink_unix(cur_dir, &name, &mut hops, &mut must_be_dir, &mut pending)?;
                    }
                    FileType::Directory => {
                        let (next_dir, next_id) = open_verified_dir_unix(cur_dir, name.as_os_str(), &st, false)?;
                        if private_trees.contains(next_id) {
                            return Err(AssetResolveError::OutsideAllowedRoots);
                        }
                        if pending.is_empty() {
                            return Err(AssetResolveError::NotRegularFile);
                        }
                        dir_stack.push(next_dir);
                        name_stack.push(name);
                    }
                    FileType::RegularFile => {
                        if !pending.is_empty() {
                            if remaining_escapes_root(name_stack.len().saturating_add(1), &pending) {
                                return Err(AssetResolveError::OutsideAllowedRoots);
                            }
                            return Err(AssetResolveError::NotRegularFile);
                        }
                        if must_be_dir {
                            return Err(AssetResolveError::NotRegularFile);
                        }
                        return open_verified_file_unix(
                            cur_dir,
                            canon_root,
                            &name_stack,
                            &name,
                            &st,
                            max_bytes,
                            before_final_open,
                        );
                    }
                    _ => return Err(AssetResolveError::NotRegularFile),
                }
            }
        }
    }

    Err(AssetResolveError::NotRegularFile)
}

#[cfg(unix)]
fn expand_symlink_unix(
    cur_dir: &File,
    name: &OsString,
    hops: &mut usize,
    must_be_dir: &mut bool,
    pending: &mut VecDeque<WalkComponent>,
) -> Result<(), AssetResolveError> {
    use rustix::fs::readlinkat;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt as _;

    if *hops >= MAX_SYMLINK_HOPS {
        return Err(AssetResolveError::OutsideAllowedRoots);
    }
    *hops += 1;
    let target_cstr = readlinkat(cur_dir, name.as_os_str(), Vec::new()).map_err(map_walk_errno)?;
    let target_bytes = target_cstr.as_bytes();
    if target_bytes.is_empty() {
        return Err(AssetResolveError::OutsideAllowedRoots);
    }
    let target_path = Path::new(OsStr::from_bytes(target_bytes));
    if target_path.is_absolute() {
        return Err(AssetResolveError::OutsideAllowedRoots);
    }
    if pending.is_empty() && target_bytes.ends_with(b"/") {
        *must_be_dir = true;
    }
    push_front_path(pending, target_path)
}

#[cfg(unix)]
fn open_verified_file_unix(
    cur_dir: &File,
    canon_root: &Path,
    name_stack: &[OsString],
    name: &OsString,
    expected: &rustix::fs::Stat,
    max_bytes: u64,
    before_final_open: Option<&dyn Fn()>,
) -> Result<OpenedAsset, AssetResolveError> {
    use rustix::fs::{FileType, Mode, OFlags, fstat, openat};

    let pre_len = u64::try_from(expected.st_size).map_err(|_| AssetResolveError::OutsideAllowedRoots)?;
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
        cur_dir,
        name.as_os_str(),
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    )
    .map_err(map_walk_errno)?;
    let file_st = fstat(&file_fd).map_err(map_walk_errno)?;
    if FileType::from_raw_mode(file_st.st_mode) != FileType::RegularFile {
        return Err(AssetResolveError::NotRegularFile);
    }
    if file_st.st_dev != expected.st_dev || file_st.st_ino != expected.st_ino {
        return Err(AssetResolveError::OutsideAllowedRoots);
    }
    let byte_len = u64::try_from(file_st.st_size).map_err(|_| AssetResolveError::OutsideAllowedRoots)?;
    if byte_len > max_bytes {
        return Err(AssetResolveError::TooLarge {
            bytes: byte_len,
            max_bytes,
        });
    }
    let mut canonical_path = canon_root.to_path_buf();
    for segment in name_stack {
        canonical_path.push(segment);
    }
    canonical_path.push(name);
    Ok(OpenedAsset {
        resolved: ResolvedAsset {
            canonical_path,
            byte_len,
        },
        file: File::from(file_fd),
        own_private_file: false,
    })
}

#[cfg(not(unix))]
pub(super) fn walk_confined_in_dir(
    canon_root: &Path,
    rel: &Path,
    trailing_sep: bool,
    max_bytes: u64,
    _private_trees: &PrivateUploadTrees,
    before_final_open: Option<&dyn Fn()>,
) -> Result<OpenedAsset, AssetResolveError> {
    let mut name_stack: Vec<OsString> = Vec::new();
    let mut pending = VecDeque::new();
    let mut must_be_dir = trailing_sep;
    let mut hops: usize = 0;

    push_front_path(&mut pending, rel)?;

    while let Some(comp) = pending.pop_front() {
        match comp {
            WalkComponent::CurDir => {}
            WalkComponent::ParentDir => {
                if name_stack.is_empty() {
                    return Err(AssetResolveError::OutsideAllowedRoots);
                }
                name_stack.pop();
            }
            WalkComponent::Normal(name) => {
                let mut cur_path = canon_root.to_path_buf();
                for seg in &name_stack {
                    cur_path.push(seg);
                }
                cur_path.push(&name);

                let meta = match std::fs::symlink_metadata(&cur_path) {
                    Ok(meta) => meta,
                    Err(err) if err.kind() == ErrorKind::NotFound => {
                        if remaining_escapes_root(name_stack.len().saturating_add(1), &pending) {
                            return Err(AssetResolveError::OutsideAllowedRoots);
                        }
                        return Err(AssetResolveError::Missing);
                    }
                    Err(err) => return Err(map_std_io_error(&err)),
                };
                let ft = meta.file_type();
                if ft.is_symlink() {
                    if hops >= MAX_SYMLINK_HOPS {
                        return Err(AssetResolveError::OutsideAllowedRoots);
                    }
                    hops += 1;
                    let target = std::fs::read_link(&cur_path).map_err(|err| map_std_io_error(&err))?;
                    if target.as_os_str().is_empty() || target.is_absolute() {
                        return Err(AssetResolveError::OutsideAllowedRoots);
                    }
                    if pending.is_empty() {
                        let s = target.to_string_lossy();
                        if s.ends_with('/') || s.ends_with('\\') {
                            must_be_dir = true;
                        }
                    }
                    push_front_path(&mut pending, &target)?;
                } else if ft.is_dir() {
                    if pending.is_empty() {
                        return Err(AssetResolveError::NotRegularFile);
                    }
                    name_stack.push(name);
                } else if ft.is_file() {
                    if !pending.is_empty() {
                        if remaining_escapes_root(name_stack.len().saturating_add(1), &pending) {
                            return Err(AssetResolveError::OutsideAllowedRoots);
                        }
                        return Err(AssetResolveError::NotRegularFile);
                    }
                    if must_be_dir {
                        return Err(AssetResolveError::NotRegularFile);
                    }
                    if let Some(hook) = before_final_open {
                        hook();
                    }
                    let file = File::open(&cur_path).map_err(|err| map_std_io_error(&err))?;
                    let file_meta = file.metadata().map_err(|err| map_std_io_error(&err))?;
                    if !file_meta.file_type().is_file() {
                        return Err(AssetResolveError::NotRegularFile);
                    }
                    let byte_len = file_meta.len();
                    if byte_len > max_bytes {
                        return Err(AssetResolveError::TooLarge {
                            bytes: byte_len,
                            max_bytes,
                        });
                    }
                    return Ok(OpenedAsset {
                        resolved: ResolvedAsset {
                            canonical_path: cur_path,
                            byte_len,
                        },
                        file,
                        own_private_file: false,
                    });
                } else {
                    return Err(AssetResolveError::NotRegularFile);
                }
            }
        }
    }

    Err(AssetResolveError::NotRegularFile)
}

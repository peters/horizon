//! Keys that tell when two destination texts name one folder.

use std::path::{Component, Path, PathBuf};

/// A cheap key without disk access, for the first check on the publisher loop.
pub(super) fn lexical_dest_key(path: &Path) -> PathBuf {
    path.components().collect()
}

pub(super) fn has_parent_dir(path: &Path) -> bool {
    path.components().any(|part| matches!(part, Component::ParentDir))
}

/// The destination resolved against the disk: the nearest existing ancestor is made canonical (symlinks
/// resolved, the stored letter case on macOS) and the missing parts are added. On macOS the key is folded
/// to lower case, because the default volume ignores letter case and the folder can be missing at this time.
/// This call blocks on file I/O: use a worker thread.
pub(super) fn resolved_dest_key(path: &Path) -> PathBuf {
    resolved_dest_key_with(path, cfg!(target_os = "macos"))
}

fn resolved_dest_key_with(path: &Path, fold_case: bool) -> PathBuf {
    let mut missing = Vec::new();
    let mut current = path;
    let resolved = loop {
        if let Ok(real) = std::fs::canonicalize(current) {
            let mut key = real;
            key.extend(missing.iter().rev());
            break key;
        }
        match (current.parent(), current.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name.to_os_string());
                current = parent;
            }
            _ => break lexical_dest_key(path),
        }
    };
    if fold_case {
        PathBuf::from(resolved.to_string_lossy().to_lowercase())
    } else {
        resolved
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_repo_clone_dest_key_resolves_symlinks_missing_parts_and_letter_case() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = std::fs::canonicalize(dir.path()).expect("canon");
        let src = root.join("src");
        std::fs::create_dir(&src).expect("src");
        std::os::unix::fs::symlink(&src, root.join("link")).expect("symlink");

        // A missing folder keeps its name under the canonical parent.
        assert_eq!(resolved_dest_key_with(&src.join("web"), false), src.join("web"));
        // A symlink to the parent, and a symlink to the folder itself, give the same key.
        assert_eq!(resolved_dest_key_with(&root.join("link/web"), false), src.join("web"));
        std::fs::create_dir(src.join("web")).expect("web");
        std::os::unix::fs::symlink(src.join("web"), root.join("alias")).expect("symlink");
        assert_eq!(resolved_dest_key_with(&root.join("alias"), false), src.join("web"));
        // With case folding (macOS), another letter case of a missing folder gives the same key.
        assert_eq!(
            resolved_dest_key_with(&src.join("Api"), true),
            resolved_dest_key_with(&src.join("api"), true)
        );
        assert_ne!(
            resolved_dest_key_with(&src.join("Api"), false),
            resolved_dest_key_with(&src.join("api"), false)
        );
        assert!(has_parent_dir(Path::new("/a/x/../web")));
        assert!(!has_parent_dir(Path::new("/a/web")));
    }
}

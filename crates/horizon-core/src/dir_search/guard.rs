//! macOS guarded-folder checks, symlink resolution, and bounded file reads.

use std::io::Read as _;
use std::path::{Component, Path, PathBuf};

/// Home folders that macOS guards with a privacy prompt; searching never asks.
pub(crate) const GUARDED: [&str; 8] = [
    "Desktop",
    "Documents",
    "Downloads",
    "Pictures",
    "Movies",
    "Music",
    "Library",
    "Public",
];

/// The most bytes read of one Git metadata file.
pub(crate) const SMALL_FILE: u64 = 256 * 1024;

/// Maximum symlink hops followed while resolving one path.
const MAX_SYMLINK_HOPS: usize = 32;

/// The person's home folder, from `HOME` or `USERPROFILE`; `None` without either.
pub(crate) fn own_home() -> Option<PathBuf> {
    ["HOME", "USERPROFILE"]
        .into_iter()
        .filter_map(std::env::var_os)
        .find(|home| !home.is_empty())
        .map(PathBuf::from)
}

/// Whether each of `paths` may be looked at: on macOS not a guarded folder
/// itself, nor a link into one, nor a path with `..`. Only links on the way
/// are read, never anything inside a guarded folder.
#[must_use]
pub fn may_look_in(paths: &[&Path]) -> bool {
    let guarded = own_home().map(|home| guarded_below(&home)).unwrap_or_default();
    paths.iter().all(|path| outside_guarded(path, &guarded))
}

/// As [`may_look_in`], with the guarded folders given explicitly.
pub(crate) fn outside_guarded(path: &Path, guarded: &[PathBuf]) -> bool {
    if guarded.is_empty() {
        return true;
    }
    // A relative path is judged where it lies, from the working folder.
    let Ok(path) = std::path::absolute(path) else {
        return false;
    };
    let path = path.as_path();
    // The system takes `..` after a link from the link's target, not from the text, so a
    // path with one could lead anywhere: it is not read as a checkout.
    if path.components().any(|part| part == Component::ParentDir) {
        return false;
    }
    let named = lexical(path);
    let inside: Vec<&PathBuf> = guarded
        .iter()
        .filter(|folder| below(&named, folder) && !below(folder, &named))
        .collect();
    // A path typed inside a guarded folder is looked at there, but no link in it leads on
    // into another one; the folder's real place is the same folder.
    let real: Vec<PathBuf> = inside
        .iter()
        .map(|folder| std::fs::canonicalize(folder).unwrap_or_else(|_| (*folder).clone()))
        .collect();
    let others: Vec<PathBuf> = guarded
        .iter()
        .filter(|folder| !inside.contains(folder) && !real.contains(folder))
        .cloned()
        .collect();
    // Links are followed one step at a time, refused before one enters a guarded folder.
    resolved(path, &others).is_some()
}

/// Where the folders that macOS guards below `root` are, by name and for real, so no link
/// leads into them either; none elsewhere.
pub(crate) fn guarded_below(root: &Path) -> Vec<PathBuf> {
    if cfg!(target_os = "macos") {
        macos_guarded_below(root)
    } else {
        Vec::new()
    }
}

/// The folders to guard for a search that starts at `root`: the guarded folders of the real
/// home folder, and those below `root` when it is another folder. A search below the home
/// folder (`~/github`) must not follow a link into `~/Documents`.
pub(crate) fn guarded_for_search(root: &Path) -> Vec<PathBuf> {
    if cfg!(target_os = "macos") {
        guarded_union(root, own_home().as_deref())
    } else {
        Vec::new()
    }
}

/// The path rule of [`guarded_for_search`], independent of the current OS and of the
/// environment so it can be unit-tested on every platform.
pub(crate) fn guarded_union(root: &Path, home: Option<&Path>) -> Vec<PathBuf> {
    let mut guarded = macos_guarded_below(root);
    for folder in home.map(macos_guarded_below).unwrap_or_default() {
        if !guarded.contains(&folder) {
            guarded.push(folder);
        }
    }
    guarded
}

/// The macOS guarded folder paths below `root`, independent of the current OS
/// so the path rule can be unit-tested on every platform.
pub(crate) fn macos_guarded_below(root: &Path) -> Vec<PathBuf> {
    GUARDED
        .iter()
        .flat_map(|name| {
            let named = root.join(name);
            let real = std::fs::canonicalize(&named).unwrap_or_else(|_| named.clone());
            [named, real]
        })
        .collect()
}

/// Where `path` really is, with every link in it followed one at a time: `None` when a
/// step would enter a guarded folder, a link cannot be read, or links loop. Each link is
/// read with `read_link` from a place already known to be outside the guarded folders, so
/// nothing inside them is ever touched. A `..` is taken one step at a time from what is
/// resolved so far, which holds no link, so it goes where the system would go.
pub(crate) fn resolved(path: &Path, guarded: &[PathBuf]) -> Option<PathBuf> {
    if guarded.is_empty() {
        return Some(std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned()));
    }
    let inside = |place: &Path| guarded.iter().any(|guarded| below(place, guarded));
    let parts = |path: &Path| -> Vec<std::ffi::OsString> {
        path.components()
            .rev()
            .map(|part| part.as_os_str().to_os_string())
            .collect()
    };
    let mut rest = parts(path);
    let mut done = PathBuf::new();
    let mut hops = 0;
    while let Some(part) = rest.pop() {
        if part == ".." {
            done.pop();
            continue;
        }
        if part == "." {
            continue;
        }
        let next = done.join(&part);
        if inside(&next) {
            return None;
        }
        let is_link = std::fs::symlink_metadata(&next).is_ok_and(|meta| meta.file_type().is_symlink());
        if !is_link {
            done = next;
            continue;
        }
        hops += 1;
        if hops > MAX_SYMLINK_HOPS {
            return None;
        }
        // The link's target follows from the link's folder, or replaces it when absolute,
        // and the rest of the path follows the target.
        let target = std::fs::read_link(&next).ok()?;
        if target.has_root() {
            done = PathBuf::new();
        }
        rest.extend(parts(&target));
    }
    let done = lexical(&done);
    (!inside(&done)).then_some(done)
}

/// A small regular file's text, reached without entering a guarded folder: never a pipe or
/// a device, whose read could wait forever, and never more than [`SMALL_FILE`] bytes.
pub(crate) fn small_file(path: &Path, guarded: &[PathBuf]) -> Option<String> {
    let place = resolved(path, guarded)?;
    let meta = std::fs::symlink_metadata(&place).ok()?;
    if !meta.is_file() || meta.len() > SMALL_FILE {
        return None;
    }
    // A file that grew since it was measured is still read no further than the limit, and
    // is not taken cut short.
    let mut text = String::new();
    std::fs::File::open(&place)
        .ok()?
        .take(SMALL_FILE + 1)
        .read_to_string(&mut text)
        .ok()?;
    (u64::try_from(text.len()).ok()? <= SMALL_FILE).then_some(text)
}

/// `path` with its `.` and `..` worked out from the text alone, without reading the disk:
/// a link's target is judged before anything is looked up through it.
pub(crate) fn lexical(path: &Path) -> PathBuf {
    let mut clean = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                clean.pop();
            }
            other => clean.push(other),
        }
    }
    clean
}

/// Whether `path` lies below `folder`, the names compared without regard to case, as a
/// case-insensitive file system such as macOS's usual one sees them.
pub(crate) fn below(path: &Path, folder: &Path) -> bool {
    let mut path = path.components();
    folder.components().all(|part| {
        path.next().is_some_and(|other| {
            other.as_os_str().to_string_lossy().to_lowercase() == part.as_os_str().to_string_lossy().to_lowercase()
        })
    })
}

#[cfg(test)]
mod tests {
    use super::{below, lexical, macos_guarded_below, outside_guarded, resolved, small_file};
    use std::fs;
    use std::path::Path;

    #[test]
    fn lexical_folds_dot_and_parent_without_disk() {
        let joined = Path::new("/home/x/github/../../x/Documents/code");
        assert_eq!(lexical(joined), Path::new("/home/x/Documents/code"));
    }

    #[test]
    fn guarded_folder_matches_case_insensitively() {
        assert!(below(
            Path::new("/Users/x/documents/code"),
            Path::new("/Users/x/Documents")
        ));
        assert!(!below(Path::new("/Users/x/code"), Path::new("/Users/x/Documents")));
    }

    #[test]
    fn relative_path_is_judged_from_working_folder() {
        let guarded = [std::env::current_dir().unwrap().join("Guarded-for-test")];
        assert!(!outside_guarded(Path::new("Guarded-for-test"), &guarded));
        assert!(outside_guarded(Path::new("elsewhere/project"), &guarded));
    }

    #[test]
    fn macos_guard_lists_all_guarded_folders_below_home() {
        let home = tempfile::tempdir().unwrap();
        let documents = home.path().join("Documents");
        fs::create_dir_all(&documents).unwrap();
        let guarded = macos_guarded_below(home.path());
        assert!(!outside_guarded(&documents, &guarded));
        assert!(!outside_guarded(&home.path().join("documents"), &guarded));
        assert!(outside_guarded(&home.path().join("code/project"), &guarded));
    }

    #[cfg(unix)]
    #[test]
    fn symlink_chain_into_guarded_folder_is_stopped() {
        let home = tempfile::tempdir().unwrap();
        let home = fs::canonicalize(home.path()).unwrap();
        let documents = home.join("Documents");
        fs::create_dir_all(documents.join("code")).unwrap();
        std::os::unix::fs::symlink(&documents, home.join("alias")).unwrap();
        std::os::unix::fs::symlink(home.join("alias"), home.join("github")).unwrap();
        let guarded = [documents];
        assert_eq!(resolved(&home.join("github"), &guarded), None);
        assert_eq!(resolved(&home.join("github/code"), &guarded), None);
        fs::create_dir_all(home.join("code")).unwrap();
        assert_eq!(resolved(&home.join("code"), &guarded), Some(home.join("code")));
    }

    #[test]
    fn small_file_rejects_oversized_files() {
        let dir = tempfile::tempdir().unwrap();
        let ok_file = dir.path().join("ok");
        let big_file = dir.path().join("big");
        fs::write(&ok_file, "hello").unwrap();
        fs::write(&big_file, vec![b'a'; 256 * 1024 + 1]).unwrap();
        assert_eq!(small_file(&ok_file, &[]).as_deref(), Some("hello"));
        assert_eq!(small_file(&big_file, &[]), None);
    }
}

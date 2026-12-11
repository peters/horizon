//! The copy of a previewed home file that the person keeps: a file in the Downloads folder of this computer.

use std::fs::OpenOptions;
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};

const MAX_STEM_CHARS: usize = 40;
const MAX_NAME_TRIES: u32 = 1000;

/// The Downloads folder of the person.
pub(super) fn downloads_folder() -> Option<PathBuf> {
    horizon_core::downloads_folder()
}

/// The name of the home file without its suffix, with only letters, digits, `-` and `_`. A name from the home
/// thus cannot hide the file, leave the folder or give the file another type.
pub(super) fn safe_stem(home_path: &str) -> String {
    let stem = Path::new(home_path)
        .file_stem()
        .map(|stem| stem.to_string_lossy())
        .unwrap_or_default();
    let stem: String = stem
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .take(MAX_STEM_CHARS)
        .collect();
    if stem.is_empty() { "file".to_owned() } else { stem }
}

/// Write the file into `folder` under a name that no file there has, and return its path. The name is `stem` and
/// `suffix`, with a number in brackets after the stem when the plain name is in use.
pub(super) fn save_copy(folder: &Path, stem: &str, suffix: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    for number in 0..MAX_NAME_TRIES {
        let name = if number == 0 {
            format!("{stem}{suffix}")
        } else {
            format!("{stem} ({number}){suffix}")
        };
        let path = folder.join(name);
        let mut file = match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        if let Err(error) = file.write_all(bytes).and_then(|()| file.sync_all()) {
            drop(file);
            let _ = std::fs::remove_file(&path);
            return Err(error);
        }
        return Ok(path);
    }
    Err(ErrorKind::AlreadyExists.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_file_preview_saves_under_a_safe_name_that_replaces_no_file() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let folder = tmp.path().join("Downloads");
        let stem = safe_stem("/home/user/../.hidden name;rm -rf.desktop");
        assert_eq!(stem, "_hidden_name_rm_-rf");
        assert_eq!(safe_stem("/"), "file");
        assert_eq!(safe_stem(&format!("/tmp/{}.png", "n".repeat(80))).len(), MAX_STEM_CHARS);

        let first = save_copy(&folder, "chart", ".png", b"one").expect("first");
        let second = save_copy(&folder, "chart", ".png", b"two").expect("second");
        assert_eq!(first, folder.join("chart.png"));
        assert_eq!(second, folder.join("chart (1).png"));
        assert_eq!(std::fs::read(&first).expect("first content"), b"one");
        assert_eq!(std::fs::read(&second).expect("second content"), b"two");

        // A folder that cannot be made gives an error and no file.
        let blocked = tmp.path().join("plain-file");
        std::fs::write(&blocked, b"x").expect("file");
        assert!(save_copy(&blocked.join("Downloads"), "chart", ".png", b"x").is_err());
    }
}

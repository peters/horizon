use std::{io, path::Path};

use super::EmbeddedFile;

pub(super) fn validate_skill_files(dir: &Path, files: &[EmbeddedFile]) -> io::Result<()> {
    match std::fs::symlink_metadata(dir) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return Err(unowned()),
    }
    let mut found = 0;
    validate_entries(dir, dir, files, &mut found)?;
    if found == files.len() { Ok(()) } else { Err(unowned()) }
}

fn validate_entries(root: &Path, dir: &Path, files: &[EmbeddedFile], found: &mut usize) -> io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let relative = path.strip_prefix(root).map_err(io::Error::other)?;
        let kind = entry.file_type()?;
        if kind.is_dir()
            && files
                .iter()
                .any(|file| Path::new(file.relative_path).starts_with(relative))
        {
            validate_entries(root, &path, files, found)?;
        } else if kind.is_file() {
            let Some(file) = files.iter().find(|file| relative == Path::new(file.relative_path)) else {
                return Err(unowned());
            };
            if std::fs::read_to_string(&path)? != file.content {
                return Err(unowned());
            }
            *found += 1;
        } else {
            return Err(unowned());
        }
    }
    Ok(())
}

fn unowned() -> io::Error {
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        "Horizon skill differs from bundled files; preserving existing content",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &[EmbeddedFile] = &[
        EmbeddedFile {
            relative_path: "SKILL.md",
            content: "sample skill",
        },
        EmbeddedFile {
            relative_path: "references/guide.md",
            content: "sample guide",
        },
    ];

    #[test]
    fn preserves_custom_partial_and_symlinked_skill_trees() {
        let temp = tempfile::tempdir().expect("temp");
        let dir = temp.path().join("sample-skill");
        assert!(validate_skill_files(&dir, SAMPLE).is_ok());
        super::super::sync_plugin_files(&dir, SAMPLE).expect("install");
        assert!(validate_skill_files(&dir, SAMPLE).is_ok());
        std::fs::write(dir.join("notes.md"), "user notes").expect("custom file");
        assert!(validate_skill_files(&dir, SAMPLE).is_err());
        std::fs::remove_file(dir.join("notes.md")).expect("remove fixture notes");
        std::fs::write(dir.join("references/guide.md"), "user reference").expect("custom reference");
        assert!(validate_skill_files(&dir, SAMPLE).is_err());
        std::fs::remove_file(dir.join("references/guide.md")).expect("partial fixture");
        assert!(validate_skill_files(&dir, SAMPLE).is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let outside = temp.path().join("outside.md");
            std::fs::write(&outside, SAMPLE[1].content).expect("outside");
            symlink(&outside, dir.join("references/guide.md")).expect("symlink");
            assert!(validate_skill_files(&dir, SAMPLE).is_err());
            assert_eq!(std::fs::read_to_string(outside).expect("unchanged"), SAMPLE[1].content);
        }
    }
}

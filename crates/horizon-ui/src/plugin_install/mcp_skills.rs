use std::{
    collections::BTreeMap,
    fmt::Write as _,
    fs::{File, TryLockError},
    io,
    path::{Component, Path},
    time::{Duration, Instant},
};

use sha2::{Digest, Sha256};

use super::EmbeddedFile;

pub(super) const BROWSER_SKILL_FILES: &[EmbeddedFile] = &[EmbeddedFile {
    relative_path: "SKILL.md",
    content: include_str!(concat!(
        env!("OUT_DIR"),
        "/assets/plugins/codex/skills/horizon-browser/SKILL.md"
    )),
}];

pub(super) const CAST_SKILL_FILES: &[EmbeddedFile] = &[
    EmbeddedFile {
        relative_path: "SKILL.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/codex/skills/horizon-cast/SKILL.md"
        )),
    },
    EmbeddedFile {
        relative_path: "references/casting.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/codex/skills/horizon-cast/references/casting.md"
        )),
    },
];

pub(super) const DEVICE_SKILL_FILES: &[EmbeddedFile] = &[EmbeddedFile {
    relative_path: "SKILL.md",
    content: include_str!(concat!(
        env!("OUT_DIR"),
        "/assets/plugins/codex/skills/horizon-device/SKILL.md"
    )),
}];

pub(super) const MOBILE_SKILL_FILES: &[EmbeddedFile] = &[
    EmbeddedFile {
        relative_path: "SKILL.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/codex/skills/horizon-mobile/SKILL.md"
        )),
    },
    EmbeddedFile {
        relative_path: "references/android.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/codex/skills/horizon-mobile/references/android.md"
        )),
    },
    EmbeddedFile {
        relative_path: "references/ios.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/codex/skills/horizon-mobile/references/ios.md"
        )),
    },
    EmbeddedFile {
        relative_path: "references/provider.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/codex/skills/horizon-mobile/references/provider.md"
        )),
    },
    EmbeddedFile {
        relative_path: "scripts/mobile_session.py",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/codex/skills/horizon-mobile/scripts/mobile_session.py"
        )),
    },
];

pub(super) const MACHINES_SKILL_FILES: &[EmbeddedFile] = &[
    EmbeddedFile {
        relative_path: "SKILL.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/codex/skills/horizon-machines/SKILL.md"
        )),
    },
    EmbeddedFile {
        relative_path: "references/aws.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/codex/skills/horizon-machines/references/aws.md"
        )),
    },
    EmbeddedFile {
        relative_path: "references/azure.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/codex/skills/horizon-machines/references/azure.md"
        )),
    },
    EmbeddedFile {
        relative_path: "references/gcp.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/codex/skills/horizon-machines/references/gcp.md"
        )),
    },
    EmbeddedFile {
        relative_path: "references/hetzner.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/codex/skills/horizon-machines/references/hetzner.md"
        )),
    },
    EmbeddedFile {
        relative_path: "references/runpod.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/codex/skills/horizon-machines/references/runpod.md"
        )),
    },
    EmbeddedFile {
        relative_path: "references/tailscale.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/codex/skills/horizon-machines/references/tailscale.md"
        )),
    },
];

pub(super) const STORIES_SKILL_FILES: &[EmbeddedFile] = &[EmbeddedFile {
    relative_path: "SKILL.md",
    content: include_str!(concat!(
        env!("OUT_DIR"),
        "/assets/plugins/codex/skills/horizon-stories/SKILL.md"
    )),
}];

pub(super) const SYNC_SKILL_FILES: &[EmbeddedFile] = &[
    EmbeddedFile {
        relative_path: "SKILL.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/codex/skills/horizon-sync/SKILL.md"
        )),
    },
    EmbeddedFile {
        relative_path: "references/cloud-home.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/codex/skills/horizon-sync/references/cloud-home.md"
        )),
    },
    EmbeddedFile {
        relative_path: "references/move-home.md",
        content: include_str!(concat!(
            env!("OUT_DIR"),
            "/assets/plugins/codex/skills/horizon-sync/references/move-home.md"
        )),
    },
];

const OWNERSHIP_RECORD: &str = ".horizon-owned.json";
const MAX_OWNERSHIP_RECORD_BYTES: u64 = 256 * 1024;
const RETIRED_CLOUD_SKILL_DIGESTS: &[(&str, &str)] = &[
    (
        "SKILL.md",
        "52db15bf97f72b28324c1cb9745fec70fe502d19c6b08631ae066b78c0c926cb",
    ),
    (
        "references/cloud.md",
        "092ac1c311c94bf7466c55259e0a51289a3c1bd9d48b5c6a8430c490b173c864",
    ),
];
const RETIRED_SPEECH_SKILL_DIGESTS: &[(&str, &str)] = &[
    (
        "SKILL.md",
        "525fc15a333b8c02467777de0c3d0204b9240cf33c126677b394734ca26b932b",
    ),
    (
        "level.py",
        "b54a9e13e385b7565614f49836b72cea5db24d1a56b9ff5581de3a6406903529",
    ),
];

struct OwnershipRecord {
    version: u32,
    files: BTreeMap<String, String>,
    pending: Option<BTreeMap<String, String>>,
}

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

/// Acquire an advisory lock on an agent MCP settings lock file with a short
/// bounded retry before deferring registration.
pub(super) fn lock_config_file(file: &File, busy_message: &'static str) -> io::Result<()> {
    let started = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(()),
            Err(TryLockError::WouldBlock) if started.elapsed() < Duration::from_secs(1) => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(TryLockError::WouldBlock) => {
                return Err(io::Error::new(io::ErrorKind::WouldBlock, busy_message));
            }
            Err(TryLockError::Error(error)) => return Err(error),
        }
    }
}

/// Whether a string list is the `args` of a browser MCP server that Horizon
/// writes: `--browser-mcp` first, then only `--remote <target>` and
/// `--profile <name>`.
pub(super) fn is_browser_mcp_args(values: &[&str]) -> bool {
    let Some((&"--browser-mcp", mut rest)) = values.split_first() else {
        return false;
    };
    let mut remote = false;
    let mut profile = false;
    while let Some((flag, tail)) = rest.split_first() {
        let Some((value, tail)) = tail.split_first() else {
            return false;
        };
        match (*flag, remote, profile) {
            ("--remote", false, _) => remote = true,
            ("--profile", true, false) => profile = true,
            _ => return false,
        }
        // A value that `ssh` reads as an option is no value of the entry.
        if value.is_empty() || value.starts_with('-') {
            return false;
        }
        rest = tail;
    }
    true
}

/// Confirm a retired `horizon-cloud` skill directory still matches Horizon's
/// installed content before startup/shutdown cleanup removes it.
pub(super) fn validate_retired_cloud_skill(dir: &Path) -> io::Result<()> {
    validate_retired_skill(dir, RETIRED_CLOUD_SKILL_DIGESTS)
}

/// Confirm a retired `horizon-speech` skill directory still matches Horizon's
/// installed content before startup/shutdown cleanup removes it.
pub(super) fn validate_retired_speech_skill(dir: &Path) -> io::Result<()> {
    validate_retired_skill(dir, RETIRED_SPEECH_SKILL_DIGESTS)
}

/// Confirm a retired skill directory still matches Horizon's installed content
/// (either its `.horizon-owned.json` record or the exact SHA-256 digests of the
/// last bundled files) before startup/shutdown cleanup removes it. Any user
/// edits, extra files, missing files, or symlinks refuse deletion so user-owned
/// content is preserved.
fn validate_retired_skill(dir: &Path, digests: &[(&str, &str)]) -> io::Result<()> {
    match std::fs::symlink_metadata(dir) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return Err(unowned()),
    }
    if let Some(record) = read_ownership_record(dir)? {
        let mut seen = Vec::new();
        validate_recorded_entries(dir, dir, &record, &mut seen)?;
        if record
            .files
            .keys()
            .any(|name| !seen.contains(name) && record.pending.as_ref().is_none_or(|next| next.contains_key(name)))
        {
            return Err(unowned());
        }
        return Ok(());
    }
    let mut found = 0;
    validate_digest_entries(dir, dir, digests, &mut found)?;
    if found == digests.len() { Ok(()) } else { Err(unowned()) }
}

fn read_ownership_record(dir: &Path) -> io::Result<Option<OwnershipRecord>> {
    let path = dir.join(OWNERSHIP_RECORD);
    match std::fs::symlink_metadata(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
        Ok(metadata) if metadata.is_file() && metadata.len() <= MAX_OWNERSHIP_RECORD_BYTES => {
            let json: serde_json::Value = serde_json::from_slice(&std::fs::read(&path)?).map_err(io::Error::other)?;
            let object = json.as_object().ok_or_else(unowned)?;
            if object.len() != 3
                || object
                    .keys()
                    .any(|key| !matches!(key.as_str(), "version" | "files" | "pending"))
            {
                return Err(unowned());
            }
            let record = OwnershipRecord {
                version: json["version"]
                    .as_u64()
                    .and_then(|value| u32::try_from(value).ok())
                    .ok_or_else(unowned)?,
                files: serde_json::from_value(json["files"].clone()).map_err(io::Error::other)?,
                pending: serde_json::from_value(json["pending"].clone()).map_err(io::Error::other)?,
            };
            if record.version != 1 || record.files.is_empty() {
                return Err(unowned());
            }
            for name in record
                .files
                .keys()
                .chain(record.pending.iter().flat_map(BTreeMap::keys))
            {
                if name == OWNERSHIP_RECORD
                    || Path::new(name)
                        .components()
                        .any(|part| !matches!(part, Component::Normal(_)))
                {
                    return Err(unowned());
                }
            }
            Ok(Some(record))
        }
        Ok(_) => Err(unowned()),
    }
}

fn validate_recorded_entries(
    root: &Path,
    dir: &Path,
    record: &OwnershipRecord,
    seen: &mut Vec<String>,
) -> io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let relative = path.strip_prefix(root).map_err(io::Error::other)?;
        if relative == Path::new(OWNERSHIP_RECORD) {
            continue;
        }
        let kind = entry.file_type()?;
        if kind.is_dir()
            && record
                .files
                .keys()
                .chain(record.pending.iter().flat_map(BTreeMap::keys))
                .any(|name| Path::new(name).starts_with(relative))
        {
            validate_recorded_entries(root, &path, record, seen)?;
        } else if kind.is_file() {
            let name = relative.to_str().ok_or_else(unowned)?.replace('\\', "/");
            let value = std::fs::read_to_string(&path)?;
            if record.files.get(&name) != Some(&value)
                && record.pending.as_ref().and_then(|files| files.get(&name)) != Some(&value)
            {
                return Err(unowned());
            }
            seen.push(name);
        } else {
            return Err(unowned());
        }
    }
    Ok(())
}

fn validate_digest_entries(root: &Path, dir: &Path, files: &[(&str, &str)], found: &mut usize) -> io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let relative = path.strip_prefix(root).map_err(io::Error::other)?;
        let kind = entry.file_type()?;
        if kind.is_dir() && files.iter().any(|(name, _)| Path::new(name).starts_with(relative)) {
            validate_digest_entries(root, &path, files, found)?;
        } else if kind.is_file() {
            let Some((_, expected_hex)) = files.iter().find(|(name, _)| relative == Path::new(name)) else {
                return Err(unowned());
            };
            if sha256_hex(&std::fs::read(&path)?) != *expected_hex {
                return Err(unowned());
            }
            *found += 1;
        } else {
            return Err(unowned());
        }
    }
    Ok(())
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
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

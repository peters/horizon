use super::{Build, BuildError, Package};
use plist::Value;
use serde::Deserialize;
use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom};
use zip::ZipArchive;

const INVALID: BuildError = BuildError::InvalidPackage;
const MAX_ENTRIES: usize = 60_000;

type Archive<'a> = ZipArchive<&'a mut File>;

pub(super) fn validate(file: &mut File, build: &Build) -> Result<(), BuildError> {
    // Limit metadata before the archive library allocates an index. Ordinary
    // device builds fit classic ZIP with one directory and no archive comment.
    let mut end = [0u8; 22];
    file.seek(SeekFrom::End(-22)).map_err(|_| INVALID)?;
    file.read_exact(&mut end).map_err(|_| INVALID)?;
    let entries = usize::from(u16::from_le_bytes([end[10], end[11]]));
    let bytes = u64::from(u32::from_le_bytes([end[12], end[13], end[14], end[15]]));
    let start = u64::from(u32::from_le_bytes([end[16], end[17], end[18], end[19]]));
    if end[..8] != *b"PK\x05\x06\0\0\0\0"
        || end[8..10] != end[10..12]
        || end[20..] != [0, 0]
        || !(1..=MAX_ENTRIES).contains(&entries)
        || bytes > 16 * 1024 * 1024
        || start + bytes + 22 != build.bytes
    {
        return Err(INVALID);
    }
    file.rewind().map_err(|_| INVALID)?;
    let mut archive = ZipArchive::new(&mut *file).map_err(|_| INVALID)?;
    if archive.len() != entries || archive.offset() != 0 {
        return Err(INVALID);
    }
    let mut names = std::collections::HashSet::with_capacity(entries);
    for index in 0..entries {
        let item = archive.by_index_data(index).map_err(|_| INVALID)?;
        let name = std::str::from_utf8(item.name_raw()).map_err(|_| INVALID)?;
        if item.encrypted()
            || item.is_symlink()
            || name.len() > 2048
            || name.contains(['\\', '\0'])
            || name
                .trim_end_matches('/')
                .split('/')
                .any(|p| matches!(p, "" | "." | ".."))
            || !names.insert(name.to_owned())
        {
            return Err(INVALID);
        }
    }
    match build.package {
        Package::Ipa => ios(&mut archive, build)?,
        Package::Apk => android(&mut archive, build, "", "AndroidManifest.xml", "classes.dex")?,
        Package::Aab => {
            check_file(&mut archive, "BundleConfig.pb")?;
            android(
                &mut archive,
                build,
                "base/",
                "manifest/AndroidManifest.xml",
                "dex/classes.dex",
            )?;
        }
    }
    drop(archive);
    file.rewind().map_err(|_| BuildError::InvalidFile)?;
    Ok(())
}

fn check_file(archive: &mut Archive<'_>, path: &str) -> Result<(), BuildError> {
    let file = archive.by_name(path).map_err(|_| INVALID)?;
    if file.is_file() && file.size() > 0 {
        Ok(())
    } else {
        Err(INVALID)
    }
}

fn read(archive: &mut Archive<'_>, path: &str, max: u64) -> Result<Vec<u8>, BuildError> {
    let file = archive.by_name(path).map_err(|_| INVALID)?;
    let size = file.size();
    if !file.is_file() || !(1..=max).contains(&size) {
        return Err(INVALID);
    }
    let mut bytes = Vec::new();
    file.take(max + 1).read_to_end(&mut bytes).map_err(|_| INVALID)?;
    if bytes.len() as u64 != size {
        return Err(INVALID);
    }
    Ok(bytes)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Marker {
    identifier: String,
    revision: String,
    environment: super::Environment,
}

fn android(archive: &mut Archive<'_>, build: &Build, base: &str, manifest: &str, dex: &str) -> Result<(), BuildError> {
    check_file(archive, &format!("{base}{manifest}"))?;
    check_file(archive, &format!("{base}{dex}"))?;
    let data = read(archive, &format!("{base}assets/horizon-test.json"), 4096).map_err(|_| BuildError::Mismatch)?;
    let marker: Marker = serde_json::from_slice(&data).map_err(|_| BuildError::Mismatch)?;
    if marker.environment != build.environment
        || marker.revision != build.revision
        || marker.identifier != build.identifier
    {
        return Err(BuildError::Mismatch);
    }
    Ok(())
}

fn ios(archive: &mut Archive<'_>, build: &Build) -> Result<(), BuildError> {
    let root = {
        let mut apps = archive.file_names_raw().filter_map(|path| {
            let path = std::str::from_utf8(path)
                .ok()?
                .strip_prefix("Payload/")?
                .strip_suffix(".app/Info.plist")?;
            (!path.is_empty() && !path.contains('/')).then_some(path)
        });
        let app = apps.next().ok_or(INVALID)?;
        if apps.next().is_some() {
            return Err(INVALID);
        }
        format!("Payload/{app}.app")
    };
    let bytes = read(archive, &format!("{root}/Info.plist"), 256 * 1024)?;
    let plist = Value::from_reader(std::io::Cursor::new(bytes)).map_err(|_| INVALID)?;
    let info = plist.as_dictionary().ok_or(INVALID)?;
    let text = |key: &str| info.get(key).and_then(Value::as_string);
    let supported = info
        .get("CFBundleSupportedPlatforms")
        .and_then(Value::as_array)
        .ok_or(INVALID)?;
    if supported.len() != 1
        || supported[0].as_string() != Some("iPhoneOS")
        || text("DTPlatformName") != Some("iphoneos")
        || text("CFBundlePackageType") != Some("APPL")
    {
        return Err(INVALID);
    }
    if text("CFBundleIdentifier") != Some(&build.identifier)
        || text("HorizonTestRevision") != Some(&build.revision)
        || text("HorizonTestEnvironment") != Some(build.environment.label())
    {
        return Err(BuildError::Mismatch);
    }
    let exe = text("CFBundleExecutable")
        .filter(|name| !name.is_empty() && !name.contains('/'))
        .ok_or(INVALID)?;
    check_file(archive, &format!("{root}/{exe}"))?;
    check_file(archive, &format!("{root}/_CodeSignature/CodeResources"))?;
    Ok(())
}

use super::{BuildError, Package, Platform};
use rustix::fs::{Mode, OFlags, open, openat};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{Read as _, Seek as _, Write as _};
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;

const READ: OFlags = OFlags::RDONLY
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK);
const DIR: OFlags = READ.union(OFlags::DIRECTORY);
const LIMIT: u64 = 512 * 1024 * 1024;

fn open_error(error: rustix::io::Errno) -> BuildError {
    if error == rustix::io::Errno::NOENT {
        BuildError::MissingBuild
    } else {
        BuildError::InvalidFile
    }
}

pub(super) fn build_folder(root: &Path) -> Result<File, BuildError> {
    let project = open(root, DIR, Mode::empty()).map_err(open_error)?;
    let dir = openat(&project, ".horizon", DIR, Mode::empty()).map_err(open_error)?;
    openat(&dir, "test-builds", DIR, Mode::empty())
        .map(File::from)
        .map_err(open_error)
}

fn regular(dir: &File, name: &str) -> Result<File, BuildError> {
    let file = File::from(openat(dir, name, READ, Mode::empty()).map_err(open_error)?);
    let meta = file.metadata().map_err(|_| BuildError::InvalidFile)?;
    if !meta.is_file() || meta.nlink() != 1 || !(1..=LIMIT).contains(&meta.len()) {
        return Err(BuildError::InvalidFile);
    }
    Ok(file)
}

pub(super) fn select(dir: &File, platform: Platform) -> Result<(Package, File), BuildError> {
    let mut found = None;
    for package in [Package::Apk, Package::Aab, Package::Ipa] {
        if package.platform() != platform {
            continue;
        }
        match regular(dir, package.file_name()) {
            Err(BuildError::MissingBuild) => {}
            Err(error) => return Err(error),
            Ok(_) if found.is_some() => return Err(BuildError::MissingBuild),
            Ok(input) => found = Some((package, input)),
        }
    }
    found.ok_or(BuildError::MissingBuild)
}

pub(super) fn signature(dir: &File) -> Result<[u8; 64], BuildError> {
    let mut sig = [0; 64];
    let mut value = regular(dir, "app.ipa.sig").map_err(|_| BuildError::Unverified)?;
    value.read_exact(&mut sig).map_err(|_| BuildError::Unverified)?;
    if value.read(&mut [0]).map_err(|_| BuildError::Unverified)? != 0 {
        return Err(BuildError::Unverified);
    }
    Ok(sig)
}

pub(super) fn snapshot(mut input: File) -> Result<(File, u64, String), BuildError> {
    let mut package = tempfile::tempfile().map_err(|_| BuildError::InvalidFile)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    let mut bytes = 0;
    loop {
        let read = input.read(&mut buffer).map_err(|_| BuildError::InvalidFile)?;
        if read == 0 {
            break;
        }
        bytes += read as u64;
        if bytes > LIMIT {
            return Err(BuildError::InvalidFile);
        }
        hash.update(&buffer[..read]);
        package
            .write_all(&buffer[..read])
            .map_err(|_| BuildError::InvalidFile)?;
    }
    package.rewind().map_err(|_| BuildError::InvalidFile)?;
    Ok((package, bytes, hex(&hash.finalize())))
}

pub(super) fn hex(digest: &[u8]) -> String {
    const DIGITS: &[u8] = b"0123456789abcdef";
    let mut value = String::with_capacity(digest.len() * 2);
    for &byte in digest {
        value.push(char::from(DIGITS[usize::from(byte >> 4)]));
        value.push(char::from(DIGITS[usize::from(byte & 15)]));
    }
    value
}

//! Identity comes from the kernel. A policy may only limit what that identity can do.
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::fs::{FileTypeExt, MetadataExt};

use rustix::fs::{Mode, OFlags, open};

use super::{Request, denied, socket_path};

const POLICY: &str = "/etc/horizon/managed-desktop.conf";
const MAX_BYTES: u64 = 8192;
const MAX_OPERATORS: usize = 64;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Grant {
    pub label: String,
    pub expires: u64,
    document: String,
}

fn trusted(meta: &fs::Metadata, mode: u32) -> bool {
    meta.uid() == 0 && meta.mode() & 0o7777 == mode
}

pub(super) fn load(control: bool) -> io::Result<String> {
    for directory in ["/etc", "/run", "/etc/horizon", "/run/horizon-desktop"] {
        let dir = fs::symlink_metadata(directory)?;
        if !dir.is_dir() || !trusted(&dir, 0o755) {
            return Err(denied());
        }
    }
    let socket = fs::symlink_metadata(socket_path(control))?;
    if !socket.file_type().is_socket() || !trusted(&socket, 0o660) {
        return Err(denied());
    }
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = File::from(open(POLICY, flags, Mode::empty())?);
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 || !trusted(&meta, 0o644) || meta.len() > MAX_BYTES {
        return Err(denied());
    }
    let mut document = String::new();
    file.take(MAX_BYTES + 1).read_to_string(&mut document)?;
    if document.len() as u64 != meta.len() {
        return Err(denied());
    }
    Ok(document)
}

fn number<T: std::str::FromStr>(word: &str) -> io::Result<T> {
    if word.is_empty() || word.starts_with('0') || !word.bytes().all(|c| c.is_ascii_digit()) {
        return Err(denied());
    }
    word.parse().map_err(|_| denied())
}

fn uid(word: &str) -> io::Result<u32> {
    let value = number(word)?;
    if value == u32::MAX {
        return Err(denied());
    }
    Ok(value)
}

fn valid_label(label: &str) -> bool {
    label.len() <= 32
        && label.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

pub(super) fn authorize(document: String, request: Request, now: u64) -> io::Result<Grant> {
    let mut lines = document.split_terminator('\n');
    if lines.next() != Some("horizon-managed-v1") {
        return Err(denied());
    }
    let desktop = lines
        .next()
        .and_then(|line| line.strip_prefix("desktop "))
        .ok_or_else(denied)?;
    if uid(desktop)? != request.desktop {
        return Err(denied());
    }
    let mut ids = BTreeSet::new();
    let mut labels = BTreeSet::new();
    let mut selected = None;
    // Parse the entire policy even when a matching operator appears first.
    for line in lines {
        let mut words = line.split(' ');
        let (Some("operator"), Some(id), Some(label), Some(role), Some(expiry), None) = (
            words.next(),
            words.next(),
            words.next(),
            words.next(),
            words.next(),
            words.next(),
        ) else {
            return Err(denied());
        };
        let id = uid(id)?;
        let expires = number::<u64>(expiry)?;
        if id == request.desktop
            || !ids.insert(id)
            || ids.len() > MAX_OPERATORS
            || !valid_label(label)
            || !labels.insert(label)
            || !matches!(role, "view" | "control")
        {
            return Err(denied());
        }
        if request.operator == id && expires > now && (!request.control || role == "control") {
            selected = Some((label.to_owned(), expires));
        }
    }
    let (label, expires) = selected.ok_or_else(denied)?;
    Ok(Grant {
        label,
        expires,
        document,
    })
}

impl Grant {
    pub(super) fn current(&self, document: &str, now: u64) -> bool {
        self.expires > now && self.document == document
    }
}

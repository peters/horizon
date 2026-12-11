//! macOS download mark for saved agent-sent files.
//!
//! A file that a browser downloads carries the `com.apple.quarantine` extended attribute, so
//! macOS examines it at its first open. The writer sets the same mark on the part file before
//! the first byte, and the rename keeps it on the final file.

use std::time::{SystemTime, UNIX_EPOCH};

/// The flags that a browser writes on a new download.
const QUARANTINE_FLAGS: &str = "0081";

/// The application name that macOS shows as the source of the file.
const QUARANTINE_AGENT: &str = "Horizon";

/// `flags;seconds since the Unix epoch in hex;application;` with an empty event identifier.
pub(crate) fn quarantine_value(downloaded_at: SystemTime) -> String {
    let seconds = downloaded_at
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since_epoch| since_epoch.as_secs());
    format!("{QUARANTINE_FLAGS};{seconds:08x};{QUARANTINE_AGENT};")
}

/// Name of the extended attribute.
#[cfg(target_os = "macos")]
pub(crate) const QUARANTINE_ATTRIBUTE: &str = "com.apple.quarantine";

/// Set the download mark on an open file.
#[cfg(target_os = "macos")]
pub(crate) fn mark_downloaded(file: &std::os::fd::OwnedFd, downloaded_at: SystemTime) -> rustix::io::Result<()> {
    rustix::fs::fsetxattr(
        file,
        QUARANTINE_ATTRIBUTE,
        quarantine_value(downloaded_at).as_bytes(),
        rustix::fs::XattrFlags::empty(),
    )
}

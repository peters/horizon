//! Shared `Hello` client version helper and in-process hub client lookup type.

use std::sync::Arc;

/// Read-only callback used by an in-process home publisher to attach the originating
/// session's sanitized `(client_software, client_version)` to home-side refusal logs.
pub type PanelFileClientLookup = Arc<dyn Fn(u64) -> Option<(String, String)> + Send + Sync>;

/// Workspace version plus the short Git commit (`<version>+<commit>`) when known at build time.
#[must_use]
pub fn horizon_client_version() -> String {
    format_client_version(env!("CARGO_PKG_VERSION"), option_env!("HORIZON_GIT_SHORT_COMMIT"))
}

/// Format a version string with an optional short commit suffix for `Hello.client_version`.
#[must_use]
pub fn format_client_version(pkg_version: &str, short_commit: Option<&str>) -> String {
    match short_commit.map(str::trim).filter(|s| !s.is_empty()) {
        Some(commit) => format!("{pkg_version}+{commit}"),
        None => pkg_version.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use horizon_sync_protocol::{CLIENT_INFO_INVALID, MAX_CLIENT_VERSION_BYTES, sanitize_client_info_for_log};

    use super::*;

    #[test]
    fn format_client_version_appends_commit_only_when_present() {
        assert_eq!(format_client_version("0.2.7", Some("a1b2c3d")), "0.2.7+a1b2c3d");
        assert_eq!(format_client_version("0.2.7", None), "0.2.7");
        assert_eq!(format_client_version("0.2.7", Some("")), "0.2.7");
        assert_eq!(format_client_version("0.2.7", Some("   ")), "0.2.7");
    }

    #[test]
    fn horizon_client_version_passes_protocol_boundary_validation() {
        let ver = horizon_client_version();
        assert!(ver.starts_with(env!("CARGO_PKG_VERSION")));
        assert_eq!(sanitize_client_info_for_log(&ver, MAX_CLIENT_VERSION_BYTES), ver);
        assert_ne!(ver, CLIENT_INFO_INVALID);
    }
}

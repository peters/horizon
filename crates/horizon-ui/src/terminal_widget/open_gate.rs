//! Trust-boundary gate for opening or revealing clicked terminal targets.
//!
//! Terminal text and OSC 8 URIs are untrusted. Targets are classified strictly
//! by their text, never by which detector produced them. Only `http://`,
//! `https://`, local `file:` URLs and local filesystem paths pass; files are
//! checked on a worker thread, non-regular files open nothing, and executables
//! or launcher extensions are revealed rather than executed.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// File types that the platform opener starts instead of showing.
const LAUNCHER_EXTENSIONS: [&str; 10] = [
    "desktop", "command", "app", "exe", "appimage", "jar", "terminal", "workflow", "action", "scpt",
];

/// Classification of a clicked terminal target from its text alone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    OpenUrl(String),
    LocalPath(PathBuf),
    Refuse,
}

/// Filesystem action chosen on the worker thread for a local path target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FileAction {
    Open(PathBuf),
    Reveal(PathBuf),
    Nothing,
}

/// Classify `target` by its text without performing any filesystem I/O.
#[must_use]
pub(crate) fn decide(target: &str, working_directory: Option<&Path>, home: Option<&Path>) -> Decision {
    if target.is_empty() {
        return Decision::Refuse;
    }
    if has_http_scheme(target) {
        return Decision::OpenUrl(target.to_owned());
    }
    if has_file_scheme(target) {
        return horizon_core::file_url_to_path(target).map_or(Decision::Refuse, Decision::LocalPath);
    }
    if target.starts_with('/') {
        return Decision::LocalPath(PathBuf::from(target));
    }
    if let Some(rest) = target.strip_prefix("~/") {
        return home.map_or(Decision::Refuse, |home_dir| Decision::LocalPath(home_dir.join(rest)));
    }
    if uri_scheme(target).is_some() {
        return Decision::Refuse;
    }
    working_directory.map_or(Decision::Refuse, |dir| Decision::LocalPath(dir.join(target)))
}

/// Whether [`decide`] lets `target` pass, from the text alone and without a path allocation. The hover feedback
/// uses it, so a target that a click refuses shows no hand cursor and no underline.
#[must_use]
pub(crate) fn passes_text_gate(target: &str, has_working_directory: bool) -> bool {
    if target.is_empty() {
        return false;
    }
    if has_http_scheme(target) || target.starts_with('/') || target.starts_with("~/") {
        return true;
    }
    if has_file_scheme(target) {
        return horizon_core::file_url_to_path(target).is_some();
    }
    uri_scheme(target).is_none() && has_working_directory
}

/// Inspect `path` on a worker thread (following symlinks) and return whether
/// the canonical regular file should be opened, revealed or ignored.
#[must_use]
pub(crate) fn check_file(path: &Path) -> FileAction {
    let Ok(metadata) = std::fs::metadata(path) else {
        return FileAction::Nothing;
    };
    if !metadata.is_file() {
        return FileAction::Nothing;
    }
    let Ok(canonical) = std::fs::canonicalize(path) else {
        return FileAction::Nothing;
    };
    if has_execute_bit(&metadata) || is_executable_extension(path) || is_executable_extension(&canonical) {
        FileAction::Reveal(canonical)
    } else {
        FileAction::Open(canonical)
    }
}

/// Extract an RFC 3986 URI scheme (`^[A-Za-z][A-Za-z0-9+.-]*:`), if present.
#[must_use]
pub(crate) fn uri_scheme(target: &str) -> Option<&str> {
    let (scheme, _) = target.split_once(':')?;
    let mut bytes = scheme.bytes();
    let first = bytes.next()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    bytes
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
        .then_some(scheme)
}

/// Run [`check_file`] and the platform opener on a named worker thread so the
/// UI thread never performs filesystem I/O.
pub(super) fn spawn_local_open(path: PathBuf) {
    let spawned = std::thread::Builder::new()
        .name("terminal-open-target".to_owned())
        .spawn(move || match check_file(&path) {
            FileAction::Open(canonical) => {
                // A lossy conversion would name a file that the check did not examine.
                let Some(arg) = canonical.to_str() else {
                    tracing::warn!("did not open a terminal target file whose path is not UTF-8");
                    return;
                };
                if let Err(error) = horizon_core::open_url(arg) {
                    tracing::warn!(%error, "failed to open terminal target file");
                }
            }
            FileAction::Reveal(canonical) => {
                if let Err(error) = horizon_core::reveal_path(&canonical) {
                    tracing::warn!(%error, "failed to reveal terminal target file");
                }
            }
            FileAction::Nothing => {}
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "failed to start terminal target opener thread");
    }
}

fn has_http_scheme(target: &str) -> bool {
    target
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("http://"))
        || target
            .get(..8)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"))
}

fn has_file_scheme(target: &str) -> bool {
    target
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("file:"))
}

fn has_execute_bit(metadata: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        false
    }
}

fn is_executable_extension(path: &Path) -> bool {
    path.extension().and_then(OsStr::to_str).is_some_and(|ext| {
        LAUNCHER_EXTENSIONS
            .iter()
            .any(|launcher| ext.eq_ignore_ascii_case(launcher))
    })
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{Decision, FileAction, check_file, decide, passes_text_gate};

    #[test]
    fn http_and_https_schemes_open_case_insensitively() {
        assert_eq!(
            decide("http://example.com/a", None, None),
            Decision::OpenUrl("http://example.com/a".to_owned())
        );
        assert_eq!(
            decide("https://example.com/a", None, None),
            Decision::OpenUrl("https://example.com/a".to_owned())
        );
        assert_eq!(
            decide("HTTPS://EXAMPLE.COM/A", None, None),
            Decision::OpenUrl("HTTPS://EXAMPLE.COM/A".to_owned())
        );
    }

    #[test]
    fn disallowed_uri_schemes_and_remote_file_urls_refuse() {
        for target in [
            "mailto:user@example.com",
            "ssh://host/repo",
            "javascript:alert(1)",
            "vscode://file/tmp/a.rs",
            "file://otherhost/tmp/a.txt",
            "http:no-slashes",
            "",
        ] {
            assert_eq!(
                decide(target, Some(Path::new("/work")), Some(Path::new("/home/u"))),
                Decision::Refuse,
                "target: {target}"
            );
        }
    }

    #[test]
    fn local_file_urls_and_home_paths_resolve() {
        assert_eq!(
            decide("file:///tmp/a.txt", None, None),
            Decision::LocalPath(PathBuf::from("/tmp/a.txt"))
        );
        assert_eq!(
            decide("file://localhost/tmp/a.txt", None, None),
            Decision::LocalPath(PathBuf::from("/tmp/a.txt"))
        );
        assert_eq!(
            decide("~/notes.txt", None, Some(Path::new("/home/u"))),
            Decision::LocalPath(PathBuf::from("/home/u/notes.txt"))
        );
        assert_eq!(decide("~/notes.txt", None, None), Decision::Refuse);
    }

    #[test]
    fn relative_paths_require_working_directory_and_allow_parent_segments() {
        assert_eq!(
            decide("src/main.rs", Some(Path::new("/repo")), None),
            Decision::LocalPath(PathBuf::from("/repo/src/main.rs"))
        );
        assert_eq!(
            decide("../other/file.txt", Some(Path::new("/repo/sub")), None),
            Decision::LocalPath(PathBuf::from("/repo/sub/../other/file.txt"))
        );
        assert_eq!(
            decide("src/main.rs", None, Some(Path::new("/home/u"))),
            Decision::Refuse
        );
    }

    #[test]
    fn text_gate_for_hover_agrees_with_the_click_decision() {
        let home = Path::new("/home/u");
        for working_directory in [None, Some(Path::new("/work"))] {
            for target in [
                "",
                "https://example.com/a",
                "HTTP://example.com/a",
                "http:no-slashes",
                "mailto:user@example.com",
                "javascript:alert(1)",
                "file:///tmp/a.txt",
                "file://localhost/tmp/a.txt",
                "file://otherhost/tmp/a.txt",
                "/tmp/a.txt",
                "~/a.txt",
                "src/main.rs",
                "../a.txt",
                "Cargo.toml",
            ] {
                let opens = decide(target, working_directory, Some(home)) != Decision::Refuse;
                assert_eq!(
                    passes_text_gate(target, working_directory.is_some()),
                    opens,
                    "target: {target:?}, working directory: {working_directory:?}"
                );
            }
        }
    }

    #[test]
    fn check_file_distinguishes_plain_executable_launcher_directory_and_missing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let canonical_dir = std::fs::canonicalize(dir.path()).expect("canonical tempdir");

        let plain = dir.path().join("plain.txt");
        std::fs::write(&plain, b"hello").expect("write plain");
        assert_eq!(check_file(&plain), FileAction::Open(canonical_dir.join("plain.txt")));

        let sub = dir.path().join("sub");
        std::fs::create_dir(&sub).expect("create subdir");
        assert_eq!(check_file(&sub), FileAction::Nothing);
        assert_eq!(
            check_file(&sub.join("../plain.txt")),
            FileAction::Open(canonical_dir.join("plain.txt"))
        );
        assert_eq!(check_file(&dir.path().join("missing.txt")), FileAction::Nothing);

        let desktop = dir.path().join("launch.desktop");
        std::fs::write(&desktop, b"[Desktop Entry]").expect("write desktop");
        assert_eq!(
            check_file(&desktop),
            FileAction::Reveal(canonical_dir.join("launch.desktop"))
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let script = dir.path().join("run.sh");
            std::fs::write(&script, b"#!/bin/sh\n").expect("write script");
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");
            assert_eq!(check_file(&script), FileAction::Reveal(canonical_dir.join("run.sh")));
        }
    }
}

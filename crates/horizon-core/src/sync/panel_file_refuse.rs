//! The folders below the home folder from which the home never serves a panel file.
//!
//! This is a refuse list, not a permit list: the home serves a picture or a PDF file from each other folder of
//! the home user, also from a folder with a name that starts with a dot. The list names the places where a
//! program keeps a secret or the private data of the person, so that a path in panel output cannot get a file
//! out of them.
//!
//! The folders of coding agents (`.claude`, `.codex` and the like) are not in the list. An agent keeps and prints
//! pictures there, and that is the main use of the fetch. The sign-in files in those folders are not pictures or
//! PDF files, so the type check refuses them.

use std::path::{Component, Path};

/// One group of the refuse list: its name for the log, and its paths below the home folder.
///
/// Each path is a list of components. `*` is one component of any name, and a component that ends with `*`
/// agrees with each name that starts with the text before it. The comparison ignores ASCII case, because the
/// filesystem of a Mac does that too. A path refuses the entry of that name and all that is below it.
const REFUSED_BELOW_HOME: &[(&str, &[&[&str]])] = &[
    (
        "keys",
        &[
            &[".ssh"],
            &[".gnupg"],
            &[".pki"],
            &[".password-store"],
            &[".local", "share", "keyrings"],
            &[".netrc"],
            &[".git-credentials"],
            &["Library", "Keychains"],
        ],
    ),
    (
        "cloud_accounts",
        &[
            &[".aws"],
            &[".azure"],
            &[".kube"],
            &[".docker"],
            &[".config", "gcloud"],
            &[".config", "gh"],
            &[".config", "hcloud"],
            &[".runpod"],
        ],
    ),
    (
        "browser_profiles",
        &[
            &[".mozilla"],
            &[".librewolf"],
            &[".thunderbird"],
            &[".config", "google-chrome*"],
            &[".config", "chromium*"],
            &[".config", "BraveSoftware"],
            &[".config", "microsoft-edge*"],
            &[".config", "vivaldi*"],
            &[".config", "opera*"],
            &[".var", "app"],
            &["snap", "chromium"],
            &["snap", "firefox"],
            &["snap", "*", "common", ".mozilla"],
            &["Library", "Cookies"],
            &["Library", "Safari"],
            &["Library", "Application Support", "Google"],
            &["Library", "Application Support", "Chromium"],
            &["Library", "Application Support", "BraveSoftware"],
            &["Library", "Application Support", "Microsoft Edge*"],
            &["Library", "Application Support", "Firefox"],
            &["Library", "Application Support", "Vivaldi"],
            &["Library", "Application Support", "com.operasoftware.Opera*"],
        ],
    ),
    (
        "horizon_state",
        &[
            &[".horizon"],
            &[".horizon-panel-files"],
            &[".config", "horizon*"],
            &[".cache", "horizon"],
            &["Library", "Caches", "horizon"],
            &["Library", "Application Support", "horizon*"],
        ],
    ),
    ("trash", &[&[".Trash"], &[".local", "share", "Trash"]]),
];

fn agrees(pattern: &str, name: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some("") => true,
        Some(start) => name
            .get(..start.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(start)),
        None => name.eq_ignore_ascii_case(pattern),
    }
}

/// The group of the refuse list that holds `rel`, a real path below the home folder. `None` when the home can
/// serve the file.
///
/// The caller gives the path after it resolved each link, so a link cannot give a refused folder another name.
/// The upload folder of a panel is below a refused folder of Horizon; the caller permits it before this check.
pub(crate) fn refused_below_home(rel: &Path) -> Option<&'static str> {
    let names: Vec<&str> = rel
        .components()
        .map(|part| match part {
            Component::Normal(name) => name.to_str(),
            _ => None,
        })
        .collect::<Option<_>>()
        .unwrap_or_default();
    if names.is_empty() {
        // A name that is not text, or a path with a part that is not a name, has no safe reading.
        return Some("unreadable_path");
    }
    REFUSED_BELOW_HOME.iter().find_map(|(group, paths)| {
        paths
            .iter()
            .any(|path| path.len() <= names.len() && path.iter().zip(&names).all(|(p, n)| agrees(p, n)))
            .then_some(*group)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group(path: &str) -> Option<&'static str> {
        refused_below_home(Path::new(path))
    }

    #[test]
    fn sync_file_refuse_list_keeps_keys_and_account_folders_closed() {
        for path in [
            ".ssh/id.png",
            ".gnupg/card.png",
            ".pki/nssdb/a.png",
            ".password-store/site.png",
            ".local/share/keyrings/login.png",
            ".netrc",
            ".git-credentials",
            "Library/Keychains/login.keychain-db",
        ] {
            assert_eq!(group(path), Some("keys"), "{path}");
        }
        for path in [
            ".aws/sso/a.png",
            ".azure/a.png",
            ".kube/cache/a.png",
            ".docker/a.png",
            ".config/gcloud/a.png",
            ".config/gh/a.png",
            ".config/hcloud/a.png",
            ".runpod/a.png",
        ] {
            assert_eq!(group(path), Some("cloud_accounts"), "{path}");
        }
    }

    #[test]
    fn sync_file_refuse_list_keeps_horizon_folders_and_the_trash_closed() {
        for path in [
            ".horizon/a.png",
            ".horizon-panel-files/panel-1/a.png",
            ".config/horizon/a.png",
            ".config/horizon-dev/a.png",
            ".cache/horizon/panel-files/panel-1/a.png",
            "Library/Caches/horizon/panel-files/panel-1/a.png",
            "Library/Application Support/Horizon/a.png",
        ] {
            assert_eq!(group(path), Some("horizon_state"), "{path}");
        }
        for path in [".Trash/a.png", ".local/share/Trash/files/a.png"] {
            assert_eq!(group(path), Some("trash"), "{path}");
        }
    }

    #[test]
    fn sync_file_refuse_list_keeps_browser_profiles_closed() {
        for path in [
            ".mozilla/firefox/p/a.png",
            ".librewolf/p/a.png",
            ".thunderbird/p/a.png",
            ".config/google-chrome/Default/a.png",
            ".config/google-chrome-beta/Default/a.png",
            ".config/chromium/Default/a.png",
            ".config/BraveSoftware/Brave-Browser/a.png",
            ".config/microsoft-edge-dev/a.png",
            ".config/vivaldi/a.png",
            ".config/opera/a.png",
            ".var/app/org.mozilla.firefox/a.png",
            "snap/chromium/common/a.png",
            "snap/firefox/common/.mozilla/a.png",
            "snap/thunderbird/common/.mozilla/a.png",
            "Library/Cookies/a.png",
            "Library/Safari/a.png",
            "Library/Application Support/Google/Chrome/a.png",
            "Library/Application Support/Chromium/a.png",
            "Library/Application Support/BraveSoftware/a.png",
            "Library/Application Support/Microsoft Edge/a.png",
            "Library/Application Support/Firefox/Profiles/a.png",
            "Library/Application Support/Vivaldi/a.png",
            "Library/Application Support/com.operasoftware.Opera/a.png",
        ] {
            assert_eq!(group(path), Some("browser_profiles"), "{path}");
        }
    }

    #[test]
    fn sync_file_refuse_list_lets_other_dot_folders_through() {
        for path in [
            "shot.png",
            // The folders of coding agents hold the pictures that an agent prints.
            ".claude/image-cache/a.png",
            ".claude.json",
            ".codex/a.png",
            ".gemini/antigravity-cli/a.png",
            ".grok/a.png",
            ".pi/agent/a.png",
            ".config/claude-code/a.png",
            "project/.github/logo.png",
            ".config/app/shot.png",
            ".cache/thumbnails/large/a.png",
            ".local/share/app/a.png",
            "project/.ssh/diagram.png",
            ".sshx/a.png",
            "snap/code/common/a.png",
            "Library/Application Support/Code/a.png",
            ".configuration/gcloud/a.png",
        ] {
            assert_eq!(group(path), None, "{path}");
        }
        // The comparison ignores case, and the entry itself is refused, not only its content.
        assert_eq!(group(".SSH/id.png"), Some("keys"));
        assert_eq!(group(".ssh"), Some("keys"));
        assert_eq!(group(".Config/GCloud/a.png"), Some("cloud_accounts"));
        // A path with a part that is not a name has no safe reading.
        assert_eq!(group("../.ssh/a.png"), Some("unreadable_path"));
        assert_eq!(group(""), Some("unreadable_path"));
    }
}

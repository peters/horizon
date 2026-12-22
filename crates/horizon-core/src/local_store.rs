use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};

use crate::error::{Error, Result};

const DOWNLOAD_KEY: &str = "XDG_DOWNLOAD_DIR=";
const DEFAULT_DOWNLOADS_FOLDER: &str = "Downloads";

pub(crate) fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

#[must_use]
pub fn user_home_dir() -> Option<PathBuf> {
    user_home_dir_from_env(env_path("HOME"), env_path("USERPROFILE"))
}

/// The Downloads folder of the person. Linux desktops record a translated folder name in `user-dirs.dirs`.
#[must_use]
pub fn downloads_folder() -> Option<PathBuf> {
    let home = user_home_dir()?;
    let recorded = if cfg!(target_os = "macos") {
        None
    } else {
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| home.join(".config"));
        std::fs::read_to_string(config.join("user-dirs.dirs")).ok()
    };
    Some(downloads_from(&home, recorded.as_deref()))
}

/// Read the folder from the text of `user-dirs.dirs`. The file gives a path below `$HOME` or an absolute path. A
/// desktop that has no such folder records the home folder itself, and then the usual name applies.
#[must_use]
pub fn downloads_from(home: &Path, user_dirs: Option<&str>) -> PathBuf {
    user_dirs
        .into_iter()
        .flat_map(str::lines)
        .filter_map(|line| line.trim().strip_prefix(DOWNLOAD_KEY))
        .next_back()
        .map(|value| value.trim().trim_matches('"'))
        .and_then(|value| match value.strip_prefix("$HOME") {
            Some(rest) => {
                let rest = rest.trim_matches('/');
                (!rest.is_empty()).then(|| home.join(rest))
            }
            None => Some(PathBuf::from(value)).filter(|path| path.is_absolute()),
        })
        .filter(|path| !path.components().any(|part| part == std::path::Component::ParentDir))
        .unwrap_or_else(|| home.join(DEFAULT_DOWNLOADS_FOLDER))
}

#[must_use]
pub fn claude_config_dir() -> Option<PathBuf> {
    claude_config_dir_from_env(env_path("CLAUDE_CONFIG_DIR"), user_home_dir())
}

#[must_use]
pub fn codex_home_dir() -> Option<PathBuf> {
    codex_home_dir_from_env(env_path("CODEX_HOME"), user_home_dir())
}

#[must_use]
pub fn grok_home_dir() -> Option<PathBuf> {
    grok_home_dir_from_env(env_path("GROK_HOME"), user_home_dir())
}

#[must_use]
pub fn agy_home_dir() -> Option<PathBuf> {
    user_home_dir().map(|home| home.join(".gemini").join("antigravity-cli"))
}

fn user_home_dir_from_env(home: Option<PathBuf>, user_profile: Option<PathBuf>) -> Option<PathBuf> {
    home.or(user_profile)
}

fn claude_config_dir_from_env(claude_config: Option<PathBuf>, user_home: Option<PathBuf>) -> Option<PathBuf> {
    claude_config.or_else(|| user_home.map(|home| home.join(".claude")))
}

fn codex_home_dir_from_env(codex_home: Option<PathBuf>, user_home: Option<PathBuf>) -> Option<PathBuf> {
    codex_home.or_else(|| user_home.map(|home| home.join(".codex")))
}

fn grok_home_dir_from_env(grok_home: Option<PathBuf>, user_home: Option<PathBuf>) -> Option<PathBuf> {
    grok_home.or_else(|| user_home.map(|home| home.join(".grok")))
}

pub(crate) fn codex_db_path() -> Option<PathBuf> {
    codex_db_path_in(&codex_home_dir()?)
}

/// Local session index maintained by the Grok CLI (`session_search.sqlite`
/// lives next to the on-disk session tree, unlike every other provider's
/// store). Missing file is not an error: the CLI creates it on first run.
pub(crate) fn grok_sessions_db_path() -> Option<PathBuf> {
    grok_home_dir().map(|home| home.join("sessions").join("session_search.sqlite"))
}

/// Local conversation index maintained by the Antigravity CLI (`agy`).
/// Missing file is not an error: the CLI creates it on first run.
pub(crate) fn agy_sessions_db_path() -> Option<PathBuf> {
    agy_home_dir().map(|home| home.join("conversation_summaries.db"))
}

pub(crate) fn codex_db_path_in(codex_home: &Path) -> Option<PathBuf> {
    let supported = codex_home.join("state_5.sqlite");
    supported.is_file().then_some(supported)
}

pub(crate) fn open_read_only_sqlite(path: &Path) -> Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let connection = Connection::open_with_flags(path, flags).map_err(|error| Error::State(error.to_string()))?;
    let _ = connection.pragma_update(None, "temp_store", "MEMORY");
    Ok(connection)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use tempfile::TempDir;

    use super::{
        claude_config_dir_from_env, codex_db_path_in, codex_home_dir_from_env, downloads_from, grok_home_dir_from_env,
        open_read_only_sqlite, user_home_dir_from_env,
    };

    #[test]
    fn downloads_folder_reads_xdg_user_dirs_and_falls_back_to_downloads() {
        let home = Path::new("/home/demo");
        let usual = home.join("Downloads");
        assert_eq!(downloads_from(home, None), usual);
        let translated = "# comment\nXDG_DESKTOP_DIR=\"$HOME/Skrivebord\"\nXDG_DOWNLOAD_DIR=\"$HOME/Nedlastinger\"\n";
        assert_eq!(downloads_from(home, Some(translated)), home.join("Nedlastinger"));
        assert_eq!(
            downloads_from(home, Some("XDG_DOWNLOAD_DIR=\"/data/incoming\"")),
            Path::new("/data/incoming")
        );
        for unusable in [
            "XDG_DOWNLOAD_DIR=\"$HOME/\"",
            "XDG_DOWNLOAD_DIR=\"relative\"",
            "XDG_DOWNLOAD_DIR=\"$HOME/../other\"",
            "",
        ] {
            assert_eq!(downloads_from(home, Some(unusable)), usual, "{unusable}");
        }
    }

    #[test]
    fn codex_store_uses_the_supported_state_database() {
        let temp = TempDir::new().expect("temp dir");
        std::fs::write(temp.path().join("state_5.sqlite"), []).expect("create current db");
        std::fs::write(temp.path().join("state_6.sqlite"), []).expect("create future db");

        assert_eq!(codex_db_path_in(temp.path()), Some(temp.path().join("state_5.sqlite")));
    }

    #[test]
    fn codex_store_does_not_open_an_unknown_schema() {
        let temp = TempDir::new().expect("temp dir");
        std::fs::write(temp.path().join("state_6.sqlite"), []).expect("create db");
        std::fs::write(temp.path().join("state_7.sqlite"), []).expect("create newer db");

        assert_eq!(codex_db_path_in(temp.path()), None);
    }

    #[test]
    fn codex_store_ignores_a_directory_with_the_supported_name() {
        let temp = TempDir::new().expect("temp dir");
        std::fs::create_dir(temp.path().join("state_5.sqlite")).expect("create misleading directory");

        assert_eq!(codex_db_path_in(temp.path()), None);
    }

    #[test]
    fn user_home_falls_back_to_the_windows_profile() {
        let profile = std::path::PathBuf::from(r"C:\Users\tester");

        assert_eq!(user_home_dir_from_env(None, Some(profile.clone())), Some(profile));
    }

    #[test]
    fn claude_config_honors_the_explicit_override() {
        let claude_config = std::path::PathBuf::from("/stores/claude");
        let user_home = std::path::PathBuf::from("/Users/tester");

        assert_eq!(
            claude_config_dir_from_env(Some(claude_config.clone()), Some(user_home.clone())),
            Some(claude_config)
        );
        assert_eq!(
            claude_config_dir_from_env(None, Some(user_home)),
            Some(std::path::PathBuf::from("/Users/tester/.claude"))
        );
    }

    #[test]
    fn codex_home_honors_the_explicit_override() {
        let codex_home = std::path::PathBuf::from("/stores/codex");
        let user_home = std::path::PathBuf::from("/Users/tester");

        assert_eq!(
            codex_home_dir_from_env(Some(codex_home.clone()), Some(user_home)),
            Some(codex_home)
        );
    }

    #[test]
    fn grok_home_honors_the_explicit_override() {
        let grok_home = std::path::PathBuf::from("/stores/grok");
        let user_home = std::path::PathBuf::from("/Users/tester");

        assert_eq!(
            grok_home_dir_from_env(Some(grok_home.clone()), Some(user_home)),
            Some(grok_home)
        );
    }

    #[test]
    fn grok_home_falls_back_to_the_dot_directory() {
        let user_home = std::path::PathBuf::from("/Users/tester");

        assert_eq!(
            grok_home_dir_from_env(None, Some(user_home)),
            Some(std::path::PathBuf::from("/Users/tester/.grok"))
        );
    }

    #[test]
    fn open_read_only_sqlite_keeps_temporary_tables_in_memory() {
        let temp = TempDir::new().expect("temp dir");
        let db_path = temp.path().join("sessions.sqlite");
        let setup = rusqlite::Connection::open(&db_path).expect("create sqlite db");
        setup
            .execute_batch("CREATE TABLE items (id INTEGER PRIMARY KEY);")
            .expect("create schema");
        drop(setup);

        let conn = open_read_only_sqlite(&db_path).expect("open read-only sqlite");
        let temp_store: i64 = conn
            .pragma_query_value(None, "temp_store", |row| row.get(0))
            .expect("read temp_store pragma");
        assert_eq!(temp_store, 2, "temp_store must be MEMORY (2) to avoid temp sort spills");
    }
}

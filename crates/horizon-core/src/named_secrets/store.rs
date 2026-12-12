//! Local SQLite store (`<horizon_home>/secrets/secrets.sqlite`) for secret values.
//!
//! One process holds at most one SQLite connection per canonical file path,
//! using the rollback journal (`journal_mode = DELETE`, `synchronous = FULL`)
//! so no `-wal` or `-shm` side files remain on disk. On Unix, both the `secrets`
//! directory (`0700`) and `secrets.sqlite` (`0600`) refuse symbolic links,
//! non-regular files, foreign owners, and group/other permission bits.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, params};
use zeroize::Zeroizing;

use super::fs_guard::{
    FileIdentity, check_existing_file_metadata, check_sidecar_symlinks, ensure_private_file, prepare_parent_directory,
    store_error, verify_existing_private_file,
};
use super::{NamedSecretError, SecretName};
use crate::HorizonHome;

/// Subdirectory inside `<horizon_home>` dedicated to local secret storage (`0700`).
pub const SECRETS_DIR_NAME: &str = "secrets";

/// SQLite database filename inside [`SECRETS_DIR_NAME`] (`0600`).
pub const SECRETS_FILE_NAME: &str = "secrets.sqlite";

/// Schema version stored in the `meta` table of [`SECRETS_FILE_NAME`].
pub const SECRETS_SCHEMA_VERSION: i64 = 1;

/// Row id prefix for named secrets inside [`SECRETS_FILE_NAME`].
pub const NAMED_PREFIX: &str = "named/";

const META_SCHEMA_VERSION: &str = "schema_version";
const IN_MEMORY_LABEL: &str = ":memory:";

const SCHEMA_V1: &str = "
CREATE TABLE secrets (
    id TEXT PRIMARY KEY,
    body BLOB NOT NULL,
    version INTEGER NOT NULL,
    updated_millis INTEGER NOT NULL
) STRICT;

CREATE TABLE meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
) STRICT;
";

const PRAGMAS: &str = "
PRAGMA journal_mode = DELETE;
PRAGMA synchronous = FULL;
PRAGMA busy_timeout = 5000;
";

/// Directory holding local secret files under `home` (`<horizon_home>/secrets`).
#[must_use]
pub fn secrets_dir(home: &HorizonHome) -> PathBuf {
    home.root().join(SECRETS_DIR_NAME)
}

/// Path to the local secrets SQLite file under `home` (`<horizon_home>/secrets/secrets.sqlite`).
#[must_use]
pub fn secrets_path(home: &HorizonHome) -> PathBuf {
    secrets_dir(home).join(SECRETS_FILE_NAME)
}

/// Row id (`named/<NAME>`) for `name` inside `secrets.sqlite`.
#[must_use]
pub fn secret_row_id(name: &SecretName) -> String {
    format!("{NAMED_PREFIX}{name}")
}

#[derive(Default)]
struct FileSlot {
    store: Mutex<Option<Weak<SecretStore>>>,
}

static OPEN_FILES: Mutex<BTreeMap<PathBuf, Arc<FileSlot>>> = Mutex::new(BTreeMap::new());

#[cfg(test)]
static OPEN_COUNTS: Mutex<BTreeMap<PathBuf, usize>> = Mutex::new(BTreeMap::new());

fn slot_for(key: &Path) -> Arc<FileSlot> {
    let mut files = OPEN_FILES.lock().unwrap_or_else(PoisonError::into_inner);
    Arc::clone(files.entry(key.to_path_buf()).or_default())
}

fn file_key(path: &Path) -> PathBuf {
    if let Ok(canonical) = fs::canonicalize(path) {
        return canonical;
    }
    let mut names = Vec::new();
    let mut current = path;
    loop {
        let Some(name) = current.file_name() else {
            return path.to_path_buf();
        };
        names.push(name.to_os_string());
        let Some(parent) = current.parent() else {
            return path.to_path_buf();
        };
        if let Ok(folder) = fs::canonicalize(parent) {
            let mut key = folder;
            for name in names.iter().rev() {
                key.push(name);
            }
            return key;
        }
        if parent.as_os_str().is_empty() {
            return path.to_path_buf();
        }
        current = parent;
    }
}

/// Single-connection local SQLite store for secret values.
pub struct SecretStore {
    path: PathBuf,
    #[cfg(unix)]
    identity: Option<FileIdentity>,
    connection: Mutex<Connection>,
}

impl fmt::Debug for SecretStore {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SecretStore")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl SecretStore {
    /// Open or create the private secrets database at `path`.
    ///
    /// # Errors
    ///
    /// Refuses symlinked directories/files/journals, non-regular files, foreign
    /// file owners, group/other permission bits, or unreadable SQLite schemas.
    pub fn open_or_create(path: PathBuf) -> Result<Arc<Self>, NamedSecretError> {
        let key = file_key(&path);
        let slot = slot_for(&key);
        let mut held = slot.store.lock().unwrap_or_else(PoisonError::into_inner);
        prepare_parent_directory(&path, true)?;
        check_sidecar_symlinks(&path)?;
        if let Some(existing) = held.as_ref().and_then(Weak::upgrade) {
            if existing.matches_live_file(&path)? {
                return Ok(existing);
            }
            *held = None;
        }
        let identity = ensure_private_file(&path)?;
        let connection = open_connection(&path)?;
        #[cfg(test)]
        {
            let mut counts = OPEN_COUNTS.lock().unwrap_or_else(PoisonError::into_inner);
            *counts.entry(key).or_insert(0) += 1;
        }
        let store = Arc::new(Self {
            path,
            #[cfg(unix)]
            identity: Some(identity),
            connection: Mutex::new(connection),
        });
        #[cfg(not(unix))]
        let _ = identity;
        *held = Some(Arc::downgrade(&store));
        Ok(store)
    }

    /// Open `path` when it exists without creating directories or files when absent.
    ///
    /// # Errors
    ///
    /// Returns [`NamedSecretError::Unavailable`] if the directory or file exists
    /// with unsafe permissions, is a symlink, or cannot be read as schema v1.
    pub fn open_if_present(path: &Path) -> Result<Option<Arc<Self>>, NamedSecretError> {
        let key = file_key(path);
        let slot = slot_for(&key);
        let mut held = slot.store.lock().unwrap_or_else(PoisonError::into_inner);
        if !prepare_parent_directory(path, false)? {
            *held = None;
            return Ok(None);
        }
        check_sidecar_symlinks(path)?;
        if let Some(existing) = held.as_ref().and_then(Weak::upgrade) {
            match existing.matches_live_file_optional(path)? {
                Some(true) => return Ok(Some(existing)),
                Some(false) => *held = None,
                None => {
                    *held = None;
                    return Ok(None);
                }
            }
        }
        let Some(identity) = verify_existing_private_file(path)? else {
            return Ok(None);
        };
        let connection = open_connection(path)?;
        #[cfg(test)]
        {
            let mut counts = OPEN_COUNTS.lock().unwrap_or_else(PoisonError::into_inner);
            *counts.entry(key).or_insert(0) += 1;
        }
        let store = Arc::new(Self {
            path: path.to_path_buf(),
            #[cfg(unix)]
            identity: Some(identity),
            connection: Mutex::new(connection),
        });
        #[cfg(not(unix))]
        let _ = identity;
        *held = Some(Arc::downgrade(&store));
        Ok(Some(store))
    }

    /// Create an isolated in-memory secret store for tests.
    ///
    /// # Errors
    ///
    /// Returns an error if SQLite cannot initialize the in-memory database.
    pub fn in_memory() -> Result<Arc<Self>, NamedSecretError> {
        let path = PathBuf::from(IN_MEMORY_LABEL);
        let connection = Connection::open_in_memory().map_err(|error| store_error(&path, &error.to_string()))?;
        prepare_schema(&connection, &path)?;
        Ok(Arc::new(Self {
            path,
            #[cfg(unix)]
            identity: None,
            connection: Mutex::new(connection),
        }))
    }

    #[cfg(test)]
    pub(super) fn open_count(path: &Path) -> usize {
        let counts = OPEN_COUNTS.lock().unwrap_or_else(PoisonError::into_inner);
        counts.get(&file_key(path)).copied().unwrap_or(0)
    }

    /// Path of the backing SQLite file (or `:memory:`).
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Read the raw secret bytes stored at `id`, if present.
    ///
    /// # Errors
    ///
    /// Returns [`NamedSecretError::Unavailable`] if SQLite fails to read the row.
    pub fn read(&self, id: &str) -> Result<Option<Zeroizing<Vec<u8>>>, NamedSecretError> {
        let connection = self.lock();
        let stored: Option<Vec<u8>> = connection
            .query_row("SELECT body FROM secrets WHERE id = ?1", params![id], |row| row.get(0))
            .optional()
            .map_err(|error| store_error(&self.path, &error.to_string()))?;
        Ok(stored.map(Zeroizing::new))
    }

    /// Metadata for stale edit detection, without reading the value.
    pub(super) fn revision(&self, id: &str) -> Result<Option<(i64, i64)>, NamedSecretError> {
        self.lock()
            .query_row(
                "SELECT version, updated_millis FROM secrets WHERE id=?1",
                params![id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|error| store_error(&self.path, &error.to_string()))
    }

    /// One conditional statement prevents another writer from changing the row between the check and the write.
    pub(super) fn change_if_current(
        &self,
        id: &str,
        version: Option<(i64, i64)>,
        value: Option<&[u8]>,
    ) -> Result<bool, NamedSecretError> {
        let connection = self.lock();
        let changed = match (version, value) {
            (None, Some(body)) => connection.execute(
                "INSERT INTO secrets (id, body, version, updated_millis) VALUES (?1, ?2, 1, ?3)
                 ON CONFLICT (id) DO NOTHING",
                params![id, body, now_millis()],
            ),
            (Some((v, t)), Some(body)) => connection.execute(
                "UPDATE secrets SET body=?4, version=version+1, updated_millis=?5
                 WHERE id=?1 AND version=?2 AND updated_millis=?3",
                params![id, v, t, body, now_millis()],
            ),
            (Some((v, t)), None) => connection.execute(
                "DELETE FROM secrets WHERE id=?1 AND version=?2 AND updated_millis=?3",
                params![id, v, t],
            ),
            (None, None) => {
                return connection
                    .query_row(
                        "SELECT NOT EXISTS(SELECT 1 FROM secrets WHERE id=?1)",
                        params![id],
                        |row| row.get(0),
                    )
                    .map_err(|error| store_error(&self.path, &error.to_string()));
            }
        };
        changed
            .map(|n| n == 1)
            .map_err(|error| store_error(&self.path, &error.to_string()))
    }

    /// Insert or replace the secret bytes at `id`.
    ///
    /// # Errors
    ///
    /// Returns [`NamedSecretError::Unavailable`] if SQLite fails to commit the row.
    pub fn write(&self, id: &str, body: &[u8]) -> Result<(), NamedSecretError> {
        let connection = self.lock();
        connection
            .execute(
                "INSERT INTO secrets (id, body, version, updated_millis) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (id) DO UPDATE SET body = excluded.body,
                     version = secrets.version + 1, updated_millis = excluded.updated_millis",
                params![id, body, 1_i64, now_millis()],
            )
            .map_err(|error| store_error(&self.path, &error.to_string()))?;
        Ok(())
    }

    /// Delete the row at `id` if present.
    ///
    /// # Errors
    ///
    /// Returns [`NamedSecretError::Unavailable`] if SQLite fails to execute the delete.
    pub fn remove(&self, id: &str) -> Result<(), NamedSecretError> {
        let connection = self.lock();
        connection
            .execute("DELETE FROM secrets WHERE id = ?1", params![id])
            .map_err(|error| store_error(&self.path, &error.to_string()))?;
        Ok(())
    }

    /// Whether a row exists for `id`.
    ///
    /// # Errors
    ///
    /// Returns [`NamedSecretError::Unavailable`] if SQLite fails to query the table.
    pub fn exists(&self, id: &str) -> Result<bool, NamedSecretError> {
        let connection = self.lock();
        let found: Option<i64> = connection
            .query_row("SELECT 1 FROM secrets WHERE id = ?1", params![id], |row| row.get(0))
            .optional()
            .map_err(|error| store_error(&self.path, &error.to_string()))?;
        Ok(found.is_some())
    }

    /// Sorted list of row ids stored in this database (names/ids only, never values).
    ///
    /// # Errors
    ///
    /// Returns [`NamedSecretError::Unavailable`] if SQLite fails to read row ids.
    pub fn ids(&self) -> Result<Vec<String>, NamedSecretError> {
        let connection = self.lock();
        let mut statement = connection
            .prepare("SELECT id FROM secrets ORDER BY id")
            .map_err(|error| store_error(&self.path, &error.to_string()))?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|error| store_error(&self.path, &error.to_string()))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|error| store_error(&self.path, &error.to_string()))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.connection.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn matches_live_file(&self, path: &Path) -> Result<bool, NamedSecretError> {
        Ok(self.matches_live_file_optional(path)?.unwrap_or(false))
    }

    fn matches_live_file_optional(&self, path: &Path) -> Result<Option<bool>, NamedSecretError> {
        let Some(live) = check_existing_file_metadata(path)? else {
            return Ok(None);
        };
        #[cfg(unix)]
        {
            Ok(Some(self.identity == Some(live)))
        }
        #[cfg(not(unix))]
        {
            let _ = live;
            Ok(Some(true))
        }
    }
}

fn open_connection(path: &Path) -> Result<Connection, NamedSecretError> {
    let connection = Connection::open(path).map_err(|error| store_error(path, &error.to_string()))?;
    connection
        .execute_batch(PRAGMAS)
        .map_err(|error| store_error(path, &error.to_string()))?;
    prepare_schema(&connection, path)?;
    Ok(connection)
}

fn prepare_schema(connection: &Connection, path: &Path) -> Result<(), NamedSecretError> {
    let has_meta: Option<i64> = connection
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'meta'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| store_error(path, &error.to_string()))?;
    if has_meta.is_none() {
        connection
            .execute_batch(SCHEMA_V1)
            .map_err(|error| store_error(path, &error.to_string()))?;
        connection
            .execute(
                "INSERT INTO meta (key, value) VALUES (?1, ?2)",
                params![META_SCHEMA_VERSION, SECRETS_SCHEMA_VERSION.to_string()],
            )
            .map_err(|error| store_error(path, &error.to_string()))?;
        return Ok(());
    }
    let stored: Option<String> = connection
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            params![META_SCHEMA_VERSION],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| store_error(path, &error.to_string()))?;
    let version = stored
        .and_then(|value| value.parse::<i64>().ok())
        .ok_or_else(|| store_error(path, "meta table holds no valid schema_version"))?;
    if version != SECRETS_SCHEMA_VERSION {
        return Err(store_error(
            path,
            &format!("has schema version {version} and this Horizon reads schema version {SECRETS_SCHEMA_VERSION}"),
        ));
    }
    Ok(())
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX))
}

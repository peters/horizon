//! SQLite schema, private file setup, version checks, and damaged-file handling
//! for `stories.sqlite`.

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Read as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, TransactionBehavior};

use super::model::StoryStoreError;

/// Current SQLite `PRAGMA user_version` for `stories.sqlite`.
pub const SCHEMA_VERSION: i32 = 1;

/// Busy wait when opening or writing `stories.sqlite`.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

const SQLITE_MAGIC: &[u8; 16] = b"SQLite format 3\0";

pub(super) const SCHEMA_V1: &str = "
CREATE TABLE stories (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    words TEXT NOT NULL,
    newest_words TEXT NOT NULL,
    words_cut INTEGER NOT NULL DEFAULT 0 CHECK (words_cut IN (0, 1)),
    newest_words_cut INTEGER NOT NULL DEFAULT 0 CHECK (newest_words_cut IN (0, 1)),
    slug TEXT,
    folder TEXT NOT NULL,
    state TEXT NOT NULL,
    next TEXT,
    waits TEXT,
    plan TEXT NOT NULL,
    created_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL,
    finished_ms INTEGER
) STRICT;
CREATE INDEX stories_by_updated ON stories (updated_ms DESC, created_ms DESC, id ASC);
CREATE INDEX stories_by_finished ON stories (finished_ms ASC, updated_ms ASC, id ASC);
CREATE TABLE story_sessions (
    story_id TEXT NOT NULL REFERENCES stories(id) ON DELETE CASCADE,
    agent TEXT NOT NULL,
    session_id TEXT NOT NULL,
    panel TEXT NOT NULL,
    first_ms INTEGER NOT NULL,
    last_ms INTEGER NOT NULL,
    ended_ms INTEGER,
    PRIMARY KEY (story_id, agent, session_id, panel)
) STRICT;
CREATE INDEX story_sessions_by_panel ON story_sessions (panel, last_ms DESC);
CREATE INDEX story_sessions_by_session ON story_sessions (agent, session_id, last_ms DESC);
CREATE INDEX story_sessions_live ON story_sessions (story_id) WHERE ended_ms IS NULL;
";

/// Outcome of opening `stories.sqlite` with damaged-file recovery.
pub(super) struct OpenedDatabase {
    pub(super) conn: Connection,
    pub(super) recovered_damaged: bool,
}

/// Opens `path` as a private (`0600`) WAL SQLite database at [`SCHEMA_VERSION`].
///
/// - A newer `user_version` is detected read-only, never opened for writing,
///   and never moved or deleted.
/// - A damaged existing file is moved aside once to
///   `stories.sqlite.damaged-<unix seconds>` and replaced by an empty store.
pub(super) fn open_database(path: &Path) -> Result<OpenedDatabase, StoryStoreError> {
    check_parent_dir(path)?;

    let mut recovered_damaged = false;
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            return Err(StoryStoreError::UnsafePath("database path must be a regular file"));
        }
        match inspect_existing(path) {
            Ok(()) => {}
            Err(err @ StoryStoreError::NewerSchemaVersion { .. }) => return Err(err),
            Err(err) if err.is_damage() => {
                set_aside_damaged(path)?;
                recovered_damaged = true;
            }
            Err(err) => return Err(err),
        }
    }

    let conn = open_for_write(path)?;
    Ok(OpenedDatabase {
        conn,
        recovered_damaged,
    })
}

fn check_parent_dir(path: &Path) -> Result<(), StoryStoreError> {
    let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return Ok(());
    };
    if let Ok(meta) = fs::symlink_metadata(parent) {
        if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
            return Err(StoryStoreError::UnsafePath("parent directory must be a real directory"));
        }
        return Ok(());
    }
    create_private_dirs(parent)?;
    Ok(())
}

fn create_private_dirs(root: &Path) -> std::io::Result<()> {
    let mut missing = Vec::new();
    let mut next = Some(root);
    while let Some(path) = next {
        if fs::symlink_metadata(path).is_ok() {
            break;
        }
        missing.push(path);
        next = path.parent();
    }
    #[cfg(unix)]
    let builder = {
        let mut builder = fs::DirBuilder::new();
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder
    };
    #[cfg(not(unix))]
    let builder = fs::DirBuilder::new();
    for path in missing.into_iter().rev() {
        match builder.create(path) {
            Ok(()) => {
                set_unix_mode(path, 0o700)?;
            }
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

/// Inspects an existing database file strictly read-only.
fn inspect_existing(path: &Path) -> Result<(), StoryStoreError> {
    if let Some(header_version) = read_header_user_version(path)?
        && header_version > SCHEMA_VERSION
    {
        return Err(StoryStoreError::NewerSchemaVersion {
            found: header_version,
            supported: SCHEMA_VERSION,
        });
    }

    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    conn.busy_timeout(BUSY_TIMEOUT)?;

    let version: i32 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version > SCHEMA_VERSION {
        return Err(StoryStoreError::NewerSchemaVersion {
            found: version,
            supported: SCHEMA_VERSION,
        });
    }
    if version < 0 {
        return Err(StoryStoreError::Damaged("negative schema version"));
    }

    let check: String = conn.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
    if !check.eq_ignore_ascii_case("ok") {
        return Err(StoryStoreError::Damaged("quick check failed"));
    }

    if version == 0 {
        let object_count: i64 = conn.query_row(
            r"SELECT COUNT(*) FROM sqlite_schema WHERE name NOT LIKE 'sqlite\_%' ESCAPE '\'",
            [],
            |row| row.get(0),
        )?;
        if object_count != 0 {
            return Err(StoryStoreError::Damaged("unexpected tables in version 0 database"));
        }
        return Ok(());
    }

    check_schema_v1(&conn)
}

/// Reads the big-endian `user_version` field (bytes 60..64) from a SQLite header
/// without opening the database through SQLite, so a newer-version file is never
/// modified even if WAL files sit beside it.
fn read_header_user_version(path: &Path) -> Result<Option<i32>, StoryStoreError> {
    let mut file = fs::File::open(path)?;
    let mut header = [0_u8; 64];
    let mut filled = 0;
    while filled < header.len() {
        let read = file.read(&mut header[filled..])?;
        if read == 0 {
            break;
        }
        filled += read;
    }
    if filled == 0 {
        return Ok(None);
    }
    if filled < header.len() || &header[..16] != SQLITE_MAGIC {
        return Err(StoryStoreError::Damaged("invalid sqlite header"));
    }
    let version = i32::from_be_bytes([header[60], header[61], header[62], header[63]]);
    Ok(Some(version))
}

fn open_for_write(path: &Path) -> Result<Connection, StoryStoreError> {
    prepare_private_file(path)?;
    let mut conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(BUSY_TIMEOUT)?;
    let journal: String = conn.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get(0))?;
    let synchronous = if journal.eq_ignore_ascii_case("wal") {
        "NORMAL"
    } else {
        "FULL"
    };
    conn.pragma_update(None, "synchronous", synchronous)?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    migrate_v1(&mut conn)?;
    set_unix_mode(path, 0o600)?;
    Ok(conn)
}

fn prepare_private_file(path: &Path) -> Result<(), StoryStoreError> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            return Err(StoryStoreError::UnsafePath("database path must be a regular file"));
        }
        set_unix_mode(path, 0o600)?;
        return Ok(());
    }
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let _ = opts.open(path)?;
    set_unix_mode(path, 0o600)?;
    Ok(())
}

fn migrate_v1(conn: &mut Connection) -> Result<(), StoryStoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version: i32 = tx.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version > SCHEMA_VERSION {
        return Err(StoryStoreError::NewerSchemaVersion {
            found: version,
            supported: SCHEMA_VERSION,
        });
    }
    if version == 0 {
        tx.execute_batch(SCHEMA_V1)?;
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    } else if version == SCHEMA_VERSION {
        check_schema_v1(&tx)?;
    } else {
        return Err(StoryStoreError::Damaged("invalid schema version"));
    }
    tx.commit()?;
    Ok(())
}

fn check_schema_v1(conn: &Connection) -> Result<(), StoryStoreError> {
    let expected = Connection::open_in_memory()?;
    expected.execute_batch(SCHEMA_V1)?;
    if schema_objects(conn)? != schema_objects(&expected)? {
        return Err(StoryStoreError::Damaged("schema mismatch"));
    }
    Ok(())
}

type SchemaObject = (String, String, String, Option<String>);

fn schema_objects(conn: &Connection) -> rusqlite::Result<BTreeSet<SchemaObject>> {
    let mut stmt = conn
        .prepare(r"SELECT type, name, tbl_name, sql FROM sqlite_schema WHERE name NOT LIKE 'sqlite\_%' ESCAPE '\'")?;
    stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?
        .collect()
}

/// Moves a damaged database and its journal files to
/// `stories.sqlite.damaged-<unix seconds>`. Journal files move first so a stale
/// journal cannot apply to the new empty database.
fn set_aside_damaged(path: &Path) -> std::io::Result<PathBuf> {
    let unix_secs = u64::try_from(crate::current_unix_millis().max(0)).unwrap_or(0) / 1_000;
    let base = with_suffix(path, &format!(".damaged-{unix_secs}"));
    let aside = if fs::symlink_metadata(&base).is_err() {
        base
    } else {
        let mut candidate = base;
        for attempt in 1_u32..=100 {
            let next = with_suffix(path, &format!(".damaged-{unix_secs}-{attempt}"));
            if fs::symlink_metadata(&next).is_err() {
                candidate = next;
                break;
            }
        }
        candidate
    };
    for suffix in ["-wal", "-shm", "-journal", ""] {
        match fs::rename(with_suffix(path, suffix), with_suffix(&aside, suffix)) {
            Ok(()) => {}
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
    }
    Ok(aside)
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

#[cfg(unix)]
fn set_unix_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_unix_mode(_path: &Path, _mode: u32) -> std::io::Result<()> {
    Ok(())
}

//! SQLite schema, private file setup, version checks, ordered migration steps,
//! and damaged-file handling for `stories.sqlite`.

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Read as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior, params};

use super::model::StoryStoreError;

type MigrationStep = fn(&Transaction<'_>) -> Result<(), StoryStoreError>;

/// Ordered migration steps starting from schema version 1.
/// Entry `i` migrates version `i + 1` to version `i + 2`.
const MIGRATION_STEPS: &[MigrationStep] = &[
    migrate_v1_to_v2,
    migrate_add_pr_media_presence,
    apply_actions_migration,
    migrate_add_story_shows,
];

const fn schema_version_for_steps(steps: usize) -> i32 {
    let mut version = 1i32;
    let mut idx = 0usize;
    while idx < steps {
        version += 1;
        idx += 1;
    }
    version
}

/// Current SQLite `PRAGMA user_version` for `stories.sqlite`.
pub const SCHEMA_VERSION: i32 = schema_version_for_steps(MIGRATION_STEPS.len());

/// Busy wait when opening or writing `stories.sqlite`.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

const SQLITE_MAGIC: &[u8; 16] = b"SQLite format 3\0";

pub const SCHEMA_V1: &str = "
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

pub(super) const MIGRATE_V1_TO_V2: &str = "
ALTER TABLE story_sessions ADD COLUMN base_input INTEGER;
ALTER TABLE story_sessions ADD COLUMN base_cache_write INTEGER;
ALTER TABLE story_sessions ADD COLUMN base_cache_read INTEGER;
ALTER TABLE story_sessions ADD COLUMN base_output INTEGER;
ALTER TABLE story_sessions ADD COLUMN newest_input INTEGER;
ALTER TABLE story_sessions ADD COLUMN newest_cache_write INTEGER;
ALTER TABLE story_sessions ADD COLUMN newest_cache_read INTEGER;
ALTER TABLE story_sessions ADD COLUMN newest_output INTEGER;
ALTER TABLE story_sessions ADD COLUMN sum_input INTEGER NOT NULL DEFAULT 0;
ALTER TABLE story_sessions ADD COLUMN sum_cache_write INTEGER NOT NULL DEFAULT 0;
ALTER TABLE story_sessions ADD COLUMN sum_cache_read INTEGER NOT NULL DEFAULT 0;
ALTER TABLE story_sessions ADD COLUMN sum_output INTEGER NOT NULL DEFAULT 0;
ALTER TABLE story_sessions ADD COLUMN tokens_complete INTEGER NOT NULL DEFAULT 0 CHECK (tokens_complete IN (0, 1));
CREATE TABLE story_prs (
    story_id TEXT NOT NULL REFERENCES stories(id) ON DELETE CASCADE,
    repository TEXT NOT NULL COLLATE NOCASE,
    number INTEGER NOT NULL,
    source TEXT NOT NULL,
    step_key TEXT,
    first_ms INTEGER,
    title TEXT NOT NULL DEFAULT '',
    branch TEXT NOT NULL DEFAULT '',
    state TEXT NOT NULL DEFAULT 'unknown',
    created_ms INTEGER,
    updated_ms INTEGER,
    finished_ms INTEGER,
    PRIMARY KEY (repository, number)
) STRICT;
CREATE INDEX story_prs_by_story ON story_prs (story_id, finished_ms ASC, updated_ms ASC, number ASC);
CREATE TABLE story_pieces (
    id TEXT PRIMARY KEY,
    story_id TEXT NOT NULL REFERENCES stories(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('step', 'pull_request')),
    step_key TEXT,
    repository TEXT COLLATE NOCASE,
    number INTEGER,
    title TEXT NOT NULL,
    finished_ms INTEGER NOT NULL,
    tokens_input INTEGER NOT NULL DEFAULT 0,
    tokens_cache_write INTEGER NOT NULL DEFAULT 0,
    tokens_cache_read INTEGER NOT NULL DEFAULT 0,
    tokens_output INTEGER NOT NULL DEFAULT 0,
    tokens_known INTEGER NOT NULL DEFAULT 0 CHECK (tokens_known IN (0, 1)),
    position INTEGER NOT NULL DEFAULT 0
) STRICT;
CREATE INDEX story_pieces_by_story ON story_pieces (story_id, finished_ms ASC, position ASC, id ASC);
CREATE UNIQUE INDEX story_pieces_unique_step
    ON story_pieces (story_id, step_key) WHERE kind = 'step' AND step_key IS NOT NULL;
CREATE UNIQUE INDEX story_pieces_unique_pr
    ON story_pieces (story_id, repository, number) WHERE kind = 'pull_request' AND repository IS NOT NULL AND number IS NOT NULL;
CREATE TABLE story_steps (
    story_id TEXT NOT NULL REFERENCES stories(id) ON DELETE CASCADE,
    step_key TEXT NOT NULL,
    started_ms INTEGER NOT NULL,
    started_input INTEGER,
    started_cache_write INTEGER,
    started_cache_read INTEGER,
    started_output INTEGER,
    PRIMARY KEY (story_id, step_key)
) STRICT;
";

/// Schema migration step adding persisted moving-picture and still-picture
/// presence (`unknown`, `no`, `yes`) to `story_prs`.
pub(super) const MIGRATE_ADD_PR_MEDIA_PRESENCE: &str = "
ALTER TABLE story_prs ADD COLUMN has_film TEXT NOT NULL DEFAULT 'unknown' CHECK (has_film IN ('unknown', 'no', 'yes'));
ALTER TABLE story_prs ADD COLUMN has_picture TEXT NOT NULL DEFAULT 'unknown' CHECK (has_picture IN ('unknown', 'no', 'yes'));
";

fn migrate_v1_to_v2(tx: &Transaction<'_>) -> Result<(), StoryStoreError> {
    tx.execute_batch(MIGRATE_V1_TO_V2)?;
    Ok(())
}

/// Adds `has_film` and `has_picture` presence columns to `story_prs` inside an
/// active migration transaction.
pub(super) fn migrate_add_pr_media_presence(tx: &Transaction<'_>) -> Result<(), StoryStoreError> {
    tx.execute_batch(MIGRATE_ADD_PR_MEDIA_PRESENCE)?;
    Ok(())
}

/// Migration step adding per-story settings, per-session lane slug overrides,
/// persisted initial notes, and bounded action idempotency results.
pub(super) const MIGRATE_ACTIONS: &str = "
ALTER TABLE stories ADD COLUMN settings TEXT;
ALTER TABLE story_sessions ADD COLUMN lane_slug TEXT;
CREATE TABLE story_notes (
    panel TEXT PRIMARY KEY,
    story_id TEXT NOT NULL REFERENCES stories(id) ON DELETE CASCADE,
    agent TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('waiting', 'sent', 'not_sent')),
    note_text TEXT NOT NULL DEFAULT '',
    queued_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL
) STRICT;
CREATE INDEX story_notes_by_story ON story_notes (story_id);
CREATE TABLE story_action_results (
    action_id BLOB PRIMARY KEY CHECK (length(action_id) = 16),
    status TEXT NOT NULL,
    story_id TEXT NOT NULL DEFAULT '',
    panel_id TEXT NOT NULL DEFAULT '',
    created_ms INTEGER NOT NULL
) STRICT;
CREATE INDEX story_action_results_by_created ON story_action_results (created_ms ASC, action_id ASC);
";

/// Applies the stories-actions migration step inside an active transaction.
pub(super) fn apply_actions_migration(tx: &Transaction<'_>) -> Result<(), StoryStoreError> {
    tx.execute_batch(MIGRATE_ACTIONS)?;
    Ok(())
}

/// Schema migration step adding `story_shows` and extending `story_pieces`
/// to accept `kind = 'show'` with a `show_key` column.
pub(super) const MIGRATE_ADD_STORY_SHOWS: &str = "
CREATE TABLE story_shows (
    story_id TEXT NOT NULL REFERENCES stories(id) ON DELETE CASCADE,
    show_key TEXT NOT NULL,
    title TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('film', 'number', 'try', 'question', 'pictures')),
    value TEXT NOT NULL DEFAULT '',
    sentence TEXT NOT NULL DEFAULT '',
    step_key TEXT,
    repository TEXT COLLATE NOCASE,
    number INTEGER,
    session_id TEXT NOT NULL,
    folder TEXT NOT NULL DEFAULT '',
    shown_ms INTEGER NOT NULL,
    PRIMARY KEY (story_id, show_key)
) STRICT;
CREATE INDEX story_shows_by_story ON story_shows (story_id, shown_ms ASC, show_key ASC);
CREATE TABLE story_pieces_new (
    id TEXT PRIMARY KEY,
    story_id TEXT NOT NULL REFERENCES stories(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('step', 'pull_request', 'show')),
    step_key TEXT,
    repository TEXT COLLATE NOCASE,
    number INTEGER,
    show_key TEXT,
    title TEXT NOT NULL,
    finished_ms INTEGER NOT NULL,
    tokens_input INTEGER NOT NULL DEFAULT 0,
    tokens_cache_write INTEGER NOT NULL DEFAULT 0,
    tokens_cache_read INTEGER NOT NULL DEFAULT 0,
    tokens_output INTEGER NOT NULL DEFAULT 0,
    tokens_known INTEGER NOT NULL DEFAULT 0 CHECK (tokens_known IN (0, 1)),
    position INTEGER NOT NULL DEFAULT 0
) STRICT;
INSERT INTO story_pieces_new (
    id, story_id, kind, step_key, repository, number, show_key, title, finished_ms,
    tokens_input, tokens_cache_write, tokens_cache_read, tokens_output, tokens_known, position
)
SELECT id, story_id, kind, step_key, repository, number, NULL, title, finished_ms,
       tokens_input, tokens_cache_write, tokens_cache_read, tokens_output, tokens_known, position
FROM story_pieces;
DROP TABLE story_pieces;
ALTER TABLE story_pieces_new RENAME TO story_pieces;
CREATE INDEX story_pieces_by_story ON story_pieces (story_id, finished_ms ASC, position ASC, id ASC);
CREATE UNIQUE INDEX story_pieces_unique_step
    ON story_pieces (story_id, step_key) WHERE kind = 'step' AND step_key IS NOT NULL;
CREATE UNIQUE INDEX story_pieces_unique_pr
    ON story_pieces (story_id, repository, number) WHERE kind = 'pull_request' AND repository IS NOT NULL AND number IS NOT NULL;
CREATE UNIQUE INDEX story_pieces_unique_show
    ON story_pieces (story_id, show_key) WHERE kind = 'show' AND show_key IS NOT NULL;
";

/// Adds `story_shows` and extends `story_pieces` for `show` pieces inside an
/// active migration transaction.
pub(super) fn migrate_add_story_shows(tx: &Transaction<'_>) -> Result<(), StoryStoreError> {
    tx.execute_batch(MIGRATE_ADD_STORY_SHOWS)?;
    Ok(())
}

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
/// - A valid schema 1 database is backed up once via `VACUUM INTO` to
///   `stories.sqlite.v1` (mode `0600`).
/// - An older schema goes through each remaining step in one transaction to
///   [`SCHEMA_VERSION`]. Any failure leaves the file at the version it had.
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

    match version {
        0 => {
            let object_count: i64 = conn.query_row(
                r"SELECT COUNT(*) FROM sqlite_schema WHERE name NOT LIKE 'sqlite\_%' ESCAPE '\'",
                [],
                |row| row.get(0),
            )?;
            if object_count != 0 {
                return Err(StoryStoreError::Damaged("unexpected tables in version 0 database"));
            }
            Ok(())
        }
        v if (1..=SCHEMA_VERSION).contains(&v) => check_schema_version(&conn, v),
        _ => Err(StoryStoreError::Damaged("invalid schema version")),
    }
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
    migrate_to_current(&mut conn, path)?;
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

fn migrate_to_current(conn: &mut Connection, path: &Path) -> Result<(), StoryStoreError> {
    let version: i32 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version > SCHEMA_VERSION {
        return Err(StoryStoreError::NewerSchemaVersion {
            found: version,
            supported: SCHEMA_VERSION,
        });
    }
    if version == 1 {
        backup_v1_once(conn, path)?;
    }
    apply_migrations(conn)
}

fn apply_migrations(conn: &mut Connection) -> Result<(), StoryStoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version: i32 = tx.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version > SCHEMA_VERSION {
        return Err(StoryStoreError::NewerSchemaVersion {
            found: version,
            supported: SCHEMA_VERSION,
        });
    }
    match version {
        0 => {
            tx.execute_batch(SCHEMA_V1)?;
            for step in MIGRATION_STEPS {
                step(&tx)?;
            }
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        v if (1..SCHEMA_VERSION).contains(&v) => {
            check_schema_version(&tx, v)?;
            let start_idx = usize::try_from(v - 1).map_err(|_| StoryStoreError::Damaged("invalid schema version"))?;
            for step in &MIGRATION_STEPS[start_idx..] {
                step(&tx)?;
            }
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        SCHEMA_VERSION => {
            check_schema_version(&tx, SCHEMA_VERSION)?;
        }
        _ => return Err(StoryStoreError::Damaged("invalid schema version")),
    }
    tx.commit()?;
    Ok(())
}

/// Runs schema initialization or one custom migration SQL batch in a single
/// `Immediate` transaction (used by migration rollback tests).
#[cfg(test)]
pub(super) fn apply_migration_transaction(conn: &mut Connection, custom_sql: &str) -> Result<(), StoryStoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version: i32 = tx.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version > SCHEMA_VERSION {
        return Err(StoryStoreError::NewerSchemaVersion {
            found: version,
            supported: SCHEMA_VERSION,
        });
    }
    match version {
        0 => {
            tx.execute_batch(SCHEMA_V1)?;
            tx.execute_batch(custom_sql)?;
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        v if (1..SCHEMA_VERSION).contains(&v) => {
            check_schema_version(&tx, v)?;
            tx.execute_batch(custom_sql)?;
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        SCHEMA_VERSION => {
            check_schema_version(&tx, SCHEMA_VERSION)?;
        }
        _ => return Err(StoryStoreError::Damaged("invalid schema version")),
    }
    tx.commit()?;
    Ok(())
}

/// Copies a schema 1 database to `stories.sqlite.v1` (mode `0600`) one time
/// through SQLite `VACUUM INTO`, never a plain file copy of a WAL database.
fn backup_v1_once(conn: &Connection, path: &Path) -> Result<(), StoryStoreError> {
    let backup = with_suffix(path, ".v1");
    if let Ok(meta) = fs::symlink_metadata(&backup) {
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            return Err(StoryStoreError::UnsafePath(
                "stories v1 backup path must be a regular file",
            ));
        }
        return Ok(());
    }
    let tmp = with_suffix(path, ".v1.tmp");
    if let Ok(meta) = fs::symlink_metadata(&tmp) {
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            return Err(StoryStoreError::UnsafePath(
                "stories v1 backup temp path must be a regular file",
            ));
        }
        fs::remove_file(&tmp)?;
    }
    let tmp_str = tmp
        .to_str()
        .ok_or(StoryStoreError::UnsafePath("stories v1 backup path must be UTF-8"))?;
    // `VACUUM INTO` accepts an empty file, so the copy is private before it has content.
    prepare_private_file(&tmp)?;
    if let Err(err) = conn.execute("VACUUM INTO ?1", params![tmp_str]) {
        let _ = fs::remove_file(&tmp);
        return Err(StoryStoreError::Sqlite(err));
    }
    if let Err(err) = fs::rename(&tmp, &backup) {
        let _ = fs::remove_file(&tmp);
        return Err(StoryStoreError::Io(err));
    }
    Ok(())
}

fn check_schema_version(conn: &Connection, version: i32) -> Result<(), StoryStoreError> {
    let step_count = usize::try_from(version - 1).map_err(|_| StoryStoreError::Damaged("invalid schema version"))?;
    if step_count > MIGRATION_STEPS.len() {
        return Err(StoryStoreError::Damaged("invalid schema version"));
    }
    let mut expected = Connection::open_in_memory()?;
    {
        let tx = expected.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(SCHEMA_V1)?;
        for step in &MIGRATION_STEPS[..step_count] {
            step(&tx)?;
        }
        tx.commit()?;
    }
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

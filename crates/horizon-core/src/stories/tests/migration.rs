use std::fs;
use std::path::Path;

use rusqlite::{Connection, params};

use super::super::schema::{
    MIGRATE_ADD_STORY_SHOWS, MIGRATE_V1_TO_V2, apply_actions_migration, apply_migration_transaction,
    migrate_add_pr_media_presence,
};
use super::super::worker::{WorkerState, handle_worker_event};
use super::super::{
    KnownPullRequest, MediaPresence, PullRequestListSlot, PullRequestPresentFacts, SCHEMA_V1, SCHEMA_VERSION,
    StoredStorySettings, StoryEvent, StoryPullRequestState, StoryState, StoryStore,
};
use super::{make_facts, make_why};
use crate::agent_work::RepositoryName;

/// Creates a real WAL-mode schema 1 database from `SCHEMA_V1` with one story
/// and one session row, leaving live WAL frames beside the main file.
fn create_real_v1_wal_db(path: &Path) {
    let conn = Connection::open(path).expect("open v1 db");
    let journal: String = conn
        .pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get(0))
        .expect("wal");
    assert!(journal.eq_ignore_ascii_case("wal"));
    conn.pragma_update(None, "foreign_keys", "ON").expect("fk");
    conn.execute_batch(SCHEMA_V1).expect("schema v1");
    conn.pragma_update(None, "user_version", 1).expect("v1");
    conn.execute(
        "INSERT INTO stories (
             id, title, words, newest_words, words_cut, newest_words_cut,
             slug, folder, state, next, waits, plan, created_ms, updated_ms, finished_ms
         ) VALUES (?1, ?2, ?3, ?4, 0, 0, ?5, ?6, ?7, NULL, NULL, '[]', 1000, 1500, NULL)",
        params![
            "0123456789abcdef0123456789abcdef",
            "Legacy story",
            "Legacy ask",
            "Legacy newest",
            "legacy-slug",
            "/example/board",
            "working",
        ],
    )
    .expect("insert v1 story");
    conn.execute(
        "INSERT INTO story_sessions (story_id, agent, session_id, panel, first_ms, last_ms, ended_ms)
         VALUES (?1, 'claude', 'sess-v1', 'panel-v1', 1000, 1500, NULL)",
        params!["0123456789abcdef0123456789abcdef"],
    )
    .expect("insert v1 session");
}

#[test]
fn migration_from_real_schema_v1_creates_private_v1_backup_and_preserves_data() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    create_real_v1_wal_db(&path);

    let store = StoryStore::open(&path).expect("migrate v1 to v2");
    let recent = store.recent(10).expect("recent after migration");
    assert_eq!(recent.len(), 1);
    assert_eq!(recent[0].id, "0123456789abcdef0123456789abcdef");
    assert_eq!(recent[0].title, "Legacy story");
    assert_eq!(recent[0].state, StoryState::Working);
    assert_eq!(recent[0].sessions.len(), 1);
    assert_eq!(recent[0].sessions[0].session_id, "sess-v1");
    assert_eq!(recent[0].sessions[0].ended_ms, Some(1_500));
    assert!(recent[0].pull_requests.is_empty());
    assert!(recent[0].pieces.is_empty());
    assert_eq!(recent[0].tokens, None);

    // Database is now at SCHEMA_VERSION (2).
    let version: i32 = store
        .connection_for_test()
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("user_version");
    assert_eq!(version, SCHEMA_VERSION);

    // Backup `stories.sqlite.v1` exists, has mode 0600, and is a readable v1 DB with all rows.
    let backup = temp.path().join("stories.sqlite.v1");
    assert!(backup.exists(), "stories.sqlite.v1 backup must be created");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(&backup).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "stories.sqlite.v1 must have mode 0600");
    }
    let backup_conn = Connection::open(&backup).expect("open backup");
    let backup_version: i32 = backup_conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("backup version");
    assert_eq!(backup_version, 1);
    let backup_title: String = backup_conn
        .query_row("SELECT title FROM stories", [], |row| row.get(0))
        .expect("backup row");
    assert_eq!(backup_title, "Legacy story");
    drop(backup_conn);
    drop(store);

    // Reopening the migrated v2 store does not overwrite the one-time backup.
    let backup_bytes = fs::read(&backup).expect("backup bytes");
    let reopened = StoryStore::open(&path).expect("reopen v2");
    assert_eq!(reopened.recent(10).expect("recent").len(), 1);
    assert_eq!(fs::read(&backup).expect("backup bytes after reopen"), backup_bytes);
}

#[test]
fn migration_failure_leaves_database_at_v1_and_worker_records_nothing() {
    // 1. Failure inside the migration SQL transaction rolls back completely to v1.
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    create_real_v1_wal_db(&path);
    {
        let mut conn = Connection::open(&path).expect("open v1");
        let broken_sql = "CREATE TABLE temp_ok (x INTEGER) STRICT; THIS IS INVALID SQL;";
        let err = apply_migration_transaction(&mut conn, broken_sql);
        assert!(err.is_err(), "broken migration SQL must fail");
        let version: i32 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("user_version");
        assert_eq!(version, 1, "failed transaction must leave user_version at 1");
        let title: String = conn
            .query_row("SELECT title FROM stories", [], |row| row.get(0))
            .expect("story row intact");
        assert_eq!(title, "Legacy story");
    }

    // 2. Failure during backup (for example, stories.sqlite.v1 blocked by a directory)
    //    leaves the file at v1 and causes the worker to disable and record nothing.
    let temp_blocked = tempfile::tempdir().expect("tempdir");
    let blocked_path = temp_blocked.path().join("stories.sqlite");
    create_real_v1_wal_db(&blocked_path);
    fs::create_dir(temp_blocked.path().join("stories.sqlite.v1")).expect("block backup path");

    let slot = PullRequestListSlot::new();
    let mut state = WorkerState::default();
    handle_worker_event(
        &blocked_path,
        100,
        &slot,
        &mut state,
        &StoryEvent::PanelObserved(Box::new(make_facts(
            "panel-new",
            "claude",
            "sess-new",
            "/example/board",
            Some(make_why("Must not write", "Must not write", None)),
            5_000,
        ))),
    );

    let conn = Connection::open(&blocked_path).expect("inspect after failed migration");
    let version: i32 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("user_version");
    assert_eq!(version, 1, "failed migration must leave file at v1");
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM stories", [], |row| row.get(0))
        .expect("story count");
    assert_eq!(count, 1, "worker must record nothing after migration failure");
}

fn create_real_v2_wal_db(path: &Path) {
    create_real_v1_wal_db(path);
    let conn = Connection::open(path).expect("open v2 db");
    conn.pragma_update(None, "foreign_keys", "ON").expect("fk");
    conn.execute_batch(MIGRATE_V1_TO_V2).expect("migrate v2");
    conn.pragma_update(None, "user_version", 2).expect("v2");
    conn.execute(
        "INSERT INTO story_prs (
             story_id, repository, number, source, step_key, first_ms,
             title, branch, state, created_ms, updated_ms, finished_ms
         ) VALUES (?1, 'example/board', 42, 'opened', NULL, 1200, 'Add demo', 'feat/demo', 'merged', 1100, 1500, 1500)",
        params!["0123456789abcdef0123456789abcdef"],
    )
    .expect("insert v2 pr");
}

#[test]
fn migration_step_adds_pr_media_presence_and_list_replaces_when_it_knows_more() {
    // 1. Step function works cleanly on an in-memory v2 schema.
    let mut mem = Connection::open_in_memory().expect("mem");
    mem.execute_batch(SCHEMA_V1).expect("v1");
    mem.execute_batch(MIGRATE_V1_TO_V2).expect("v2");
    let tx = mem.transaction().expect("tx");
    migrate_add_pr_media_presence(&tx).expect("step");
    tx.commit().expect("commit");

    // 2. Real v2 WAL database upgrades cleanly to SCHEMA_VERSION, keeping existing PRs as Unknown.
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    create_real_v2_wal_db(&path);

    let mut store = StoryStore::open(&path).expect("migrate v2 to current");
    let version: i32 = store
        .connection_for_test()
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("user_version");
    assert_eq!(version, SCHEMA_VERSION);

    let recent = store.recent(10).expect("recent");
    assert_eq!(recent.len(), 1);
    assert_eq!(recent[0].pull_requests.len(), 1);
    assert_eq!(recent[0].pull_requests[0].has_film, MediaPresence::Unknown);
    assert_eq!(recent[0].pull_requests[0].has_picture, MediaPresence::Unknown);

    // 3. A GitHub list that knows more replaces the stored presence; Unknown does not erase Yes/No.
    let known_yes = [KnownPullRequest {
        repository: RepositoryName::parse("example/board").expect("repo"),
        number: 42,
        title: "Add demo".to_owned(),
        branch: "feat/demo".to_owned(),
        state: StoryPullRequestState::Merged,
        created_ms: Some(1_100),
        updated_ms: Some(1_600),
        finished_ms: Some(1_500),
        present: PullRequestPresentFacts {
            has_picture: true,
            has_film: MediaPresence::Yes,
            ..PullRequestPresentFacts::default()
        },
    }];
    assert!(
        store
            .apply_known_pull_requests(&known_yes, &[], 2_000)
            .expect("apply yes")
    );
    let after_yes = store.recent(10).expect("after yes");
    assert_eq!(after_yes[0].pull_requests[0].has_film, MediaPresence::Yes);
    assert_eq!(after_yes[0].pull_requests[0].has_picture, MediaPresence::Yes);

    let known_unknown_film = [KnownPullRequest {
        present: PullRequestPresentFacts {
            has_picture: true,
            has_film: MediaPresence::Unknown,
            ..PullRequestPresentFacts::default()
        },
        ..known_yes[0].clone()
    }];
    let _ = store
        .apply_known_pull_requests(&known_unknown_film, &[], 2_100)
        .expect("apply unknown");
    let after_unknown = store.recent(10).expect("after unknown");
    assert_eq!(after_unknown[0].pull_requests[0].has_film, MediaPresence::Yes);

    let known_no = [KnownPullRequest {
        present: PullRequestPresentFacts {
            has_picture: false,
            has_film: MediaPresence::No,
            ..PullRequestPresentFacts::default()
        },
        ..known_yes[0].clone()
    }];
    assert!(
        store
            .apply_known_pull_requests(&known_no, &[], 2_200)
            .expect("apply no")
    );
    let after_no = store.recent(10).expect("after no");
    assert_eq!(after_no[0].pull_requests[0].has_film, MediaPresence::No);
    assert_eq!(after_no[0].pull_requests[0].has_picture, MediaPresence::No);

    // 4. A failed transaction rolls back and leaves user_version at 2.
    let temp_fail = tempfile::tempdir().expect("tempdir fail");
    let fail_path = temp_fail.path().join("stories.sqlite");
    create_real_v2_wal_db(&fail_path);
    let mut fail_conn = Connection::open(&fail_path).expect("open v2 fail");
    assert!(apply_migration_transaction(&mut fail_conn, "INVALID SQL HERE;").is_err());
    let fail_ver: i32 = fail_conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("version");
    assert_eq!(fail_ver, 2);
}

/// Creates a real WAL-mode schema 3 database with a story, a session, a pull request and a piece.
fn create_real_v3_wal_db(path: &Path) {
    create_real_v2_wal_db(path);
    let mut conn = Connection::open(path).expect("open v3 db");
    conn.pragma_update(None, "foreign_keys", "ON").expect("fk");
    let tx = conn.transaction().expect("tx");
    migrate_add_pr_media_presence(&tx).expect("migrate v3");
    tx.pragma_update(None, "user_version", 3).expect("v3");
    tx.execute("UPDATE story_prs SET has_film = 'yes', has_picture = 'no'", [])
        .expect("set media");
    tx.execute(
        "INSERT INTO story_pieces (id, story_id, kind, step_key, title, finished_ms, position)
         VALUES ('piecev30000000000000000000000001', ?1, 'step', 'done step', 'Done step', 1400, 0)",
        params!["0123456789abcdef0123456789abcdef"],
    )
    .expect("insert v3 piece");
    tx.commit().expect("commit v3");
}

#[test]
fn migration_from_real_schema_v3_to_v4_preserves_all_rows_and_rolls_back_on_error() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    create_real_v3_wal_db(&path);

    let mut store = StoryStore::open(&path).expect("migrate v3 to current");
    let version: i32 = store
        .connection_for_test()
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("user_version");
    assert_eq!(version, SCHEMA_VERSION);

    let recent = store.recent(10).expect("recent");
    assert_eq!(recent.len(), 1);
    let row = &recent[0];
    assert_eq!(row.title, "Legacy story");
    assert_eq!(row.sessions.len(), 1);
    assert_eq!(row.sessions[0].lane_slug, None);
    assert_eq!(row.pull_requests.len(), 1);
    assert_eq!(row.pull_requests[0].number, 42);
    assert_eq!(row.pull_requests[0].has_film, MediaPresence::Yes);
    assert_eq!(row.pull_requests[0].has_picture, MediaPresence::No);
    assert_eq!(row.pieces.len(), 1);
    assert_eq!(row.settings, None);
    assert!(row.notes.is_empty());

    // New settings on the migrated story stay in the store.
    let updated = store
        .update_story_settings(
            &row.id,
            &StoredStorySettings {
                agent: "codex".into(),
                model: "gpt-6.2-sol".into(),
                effort: "high".into(),
                may_merge: true,
                ..StoredStorySettings::default()
            },
            3_000,
        )
        .expect("update settings");
    assert!(updated);
    let reloaded = store.load_story(&row.id).expect("load").expect("exists");
    assert_eq!(
        reloaded.settings.as_ref().map(|s| s.model.as_str()),
        Some("gpt-6.2-sol")
    );

    // A step that fails leaves the version and the tables of version 3.
    let bad_path = temp.path().join("bad-v3.sqlite");
    create_real_v3_wal_db(&bad_path);
    let mut bad_conn = Connection::open(&bad_path).expect("open bad v3");
    let half_step = "ALTER TABLE stories ADD COLUMN settings TEXT; BAD SQL;";
    assert!(apply_migration_transaction(&mut bad_conn, half_step).is_err());
    let still_v3: i32 = bad_conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("still v3");
    assert_eq!(still_v3, 3);
    assert!(bad_conn.prepare("SELECT settings FROM stories").is_err());
}

/// Creates a real WAL-mode schema 4 database from the schema 3 database, with two pieces.
fn create_real_v4_wal_db(path: &Path) {
    create_real_v3_wal_db(path);
    let mut conn = Connection::open(path).expect("open v4 db");
    conn.pragma_update(None, "foreign_keys", "ON").expect("fk");
    let tx = conn.transaction().expect("tx");
    apply_actions_migration(&tx).expect("migrate v4");
    tx.pragma_update(None, "user_version", 4).expect("v4");
    tx.execute(
        "INSERT INTO story_pieces (
             id, story_id, kind, step_key, repository, number, title, finished_ms, position
         ) VALUES ('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', ?1, 'pull_request', NULL, 'example/board', 42, 'Add demo', 1500, 10)",
        params!["0123456789abcdef0123456789abcdef"],
    )
    .expect("insert v4 piece");
    tx.commit().expect("commit v4");
}

#[test]
fn migration_step_adds_story_shows_preserves_pieces_and_rolls_back_on_error() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    create_real_v4_wal_db(&path);

    let store = StoryStore::open(&path).expect("migrate v4 to current");
    let version: i32 = store
        .connection_for_test()
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("user_version");
    assert_eq!(version, SCHEMA_VERSION);

    let recent = store.recent(10).expect("recent");
    assert_eq!(recent.len(), 1);
    assert_eq!(recent[0].pull_requests.len(), 1);
    let titles: Vec<_> = recent[0].pieces.iter().map(|piece| piece.title.as_str()).collect();
    assert_eq!(titles, ["Done step", "Add demo"]);
    assert_eq!(recent[0].pieces[1].id, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    assert!(recent[0].shows.is_empty());

    // The complete step rolls back when a later statement fails, and version 4 stays.
    let bad_path = temp.path().join("bad-v4.sqlite");
    create_real_v4_wal_db(&bad_path);
    let mut bad_conn = Connection::open(&bad_path).expect("open bad v4");
    let half_step = format!("{MIGRATE_ADD_STORY_SHOWS} BAD SQL;");
    assert!(apply_migration_transaction(&mut bad_conn, &half_step).is_err());
    let still_v4: i32 = bad_conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("still v4");
    assert_eq!(still_v4, 4);
    assert!(bad_conn.prepare("SELECT title FROM story_shows").is_err());
    let pieces: i64 = bad_conn
        .query_row("SELECT COUNT(*) FROM story_pieces", [], |row| row.get(0))
        .expect("pieces stay");
    assert_eq!(pieces, 2);
}

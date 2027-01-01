use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde_json::Value;

use super::{APPLICATION_ID, IndexError, MIGRATIONS, SCHEMA_VERSION, open_for_write_with, read_board};
use crate::panel::PanelResume;
use crate::{
    AgentSessionBinding, CanvasViewState, HorizonHome, PanelKind, PanelState, RuntimeState, SessionStore, WindowConfig,
    WorkspaceState,
};

struct Fixture {
    _root: tempfile::TempDir,
    home: HorizonHome,
    store: SessionStore,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::Builder::new()
            .prefix("horizon-runtime-index-")
            .tempdir()
            .expect("temp root");
        let home = HorizonHome::from_root(root.path().to_path_buf());
        let store = SessionStore::new(home.clone(), home.config_path());
        Self {
            _root: root,
            home,
            store,
        }
    }

    /// A second store on the same home, as another Horizon process has.
    fn other_process(&self) -> SessionStore {
        SessionStore::new(self.home.clone(), self.home.config_path())
    }

    fn create(&self, state: RuntimeState) -> String {
        self.store
            .create_session_from_runtime(state)
            .expect("create session")
            .session_id
    }

    fn yaml(&self, session: &str) -> PathBuf {
        self.home.session_runtime_path(session)
    }

    fn index(&self, session: &str) -> PathBuf {
        self.home.session_runtime_index_path(session)
    }

    fn loaded(&self, session: &str) -> RuntimeState {
        self.store
            .resume_session(session)
            .expect("resume session")
            .runtime_state
    }
}

fn panel(local_id: &str, kind: PanelKind) -> PanelState {
    PanelState {
        local_id: local_id.into(),
        name: format!("Synthetic {local_id}"),
        kind,
        command: Some("synthetic-shell".into()),
        args: vec!["--isolated".into()],
        cwd: Some("/synthetic/repository".into()),
        position: Some([10.0, 20.0]),
        size: Some([520.0, 500.0]),
        ..PanelState::default()
    }
}

fn workspace(local_id: &str, panels: Vec<PanelState>) -> WorkspaceState {
    WorkspaceState {
        local_id: local_id.into(),
        name: format!("Synthetic {local_id}"),
        cwd: Some("/synthetic/repository".into()),
        position: Some([0.0, 40.0]),
        panels,
        ..WorkspaceState::default()
    }
}

fn board() -> RuntimeState {
    let mut agent = panel("agent", PanelKind::Claude);
    agent.resume = PanelResume::Session {
        session_id: "saved-session".into(),
    };
    agent.session_binding = Some(AgentSessionBinding::new(
        PanelKind::Claude,
        "saved-session".into(),
        Some("/synthetic/repository".into()),
        Some("Continue the synthetic task".into()),
        Some(42),
    ));
    let mut state = RuntimeState {
        window: Some(WindowConfig::default()),
        canvas_view: Some(CanvasViewState::new([24.0, -12.0], 1.5)),
        active_workspace_local_id: Some("second".into()),
        focused_panel_local_id: Some("agent".into()),
        workspaces: vec![
            workspace("first", vec![panel("shell", PanelKind::Shell), agent]),
            workspace("second", vec![panel("device", PanelKind::Device)]),
            workspace("empty", Vec::new()),
        ],
        ..RuntimeState::default()
    };
    add_cloud(&mut state, "second");
    state
}

fn add_cloud(state: &mut RuntimeState, workspace: &str) {
    state.cloud_groups.push(serde_json::json!({
        "issue": 104,
        "workspace": workspace,
        "environment": {"id": "issue-104", "image": "synthetic", "connection": "LocalPrototype"},
        "panels": ["device"],
    }));
}

fn value(state: &RuntimeState) -> Value {
    serde_json::to_value(state).expect("state value")
}

fn indexed(path: &Path) -> RuntimeState {
    read_board(path)
        .expect("readable index")
        .expect("index has a board")
        .state
}

fn query<T: rusqlite::types::FromSql>(path: &Path, sql: &str) -> T {
    Connection::open(path)
        .expect("open index")
        .query_row(sql, [], |row| row.get(0))
        .expect("query index")
}

fn index_files(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("session dir")
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| name.starts_with("runtime.sqlite"))
        .collect();
    names.sort();
    names
}

#[test]
fn every_schema_version_has_one_migration_and_a_new_index_is_marked() {
    let fixture = Fixture::new();
    let session = fixture.create(board());

    assert_eq!(MIGRATIONS.len(), usize::try_from(SCHEMA_VERSION).expect("version"));
    assert_eq!(
        query::<i32>(&fixture.index(&session), "PRAGMA application_id"),
        APPLICATION_ID
    );
    assert_eq!(
        query::<i32>(&fixture.index(&session), "PRAGMA user_version"),
        SCHEMA_VERSION
    );
    assert_eq!(
        query::<String>(&fixture.index(&session), "PRAGMA journal_mode").to_lowercase(),
        "wal"
    );
}

#[test]
fn a_saved_board_reads_back_from_the_index_with_its_environments() {
    let fixture = Fixture::new();
    let state = board();
    let session = fixture.create(state.clone());

    assert_eq!(value(&indexed(&fixture.index(&session))), value(&state));
    assert_eq!(value(&fixture.loaded(&session)), value(&state));
    let environments: Option<String> = query(
        &fixture.index(&session),
        "SELECT environments FROM workspaces WHERE local_id = 'second'",
    );
    let environments: Value = serde_json::from_str(&environments.expect("cloud environments")).expect("json");
    assert_eq!(environments[0]["id"], "issue-104");
    let local: Option<String> = query(
        &fixture.index(&session),
        "SELECT environments FROM workspaces WHERE local_id = 'first'",
    );
    assert_eq!(local, None);
    assert_eq!(
        query::<i64>(
            &fixture.index(&session),
            "SELECT count(*) FROM panels WHERE kind = 'claude'"
        ),
        1
    );
}

#[test]
fn a_board_without_runtime_yaml_loads_from_the_index() {
    let fixture = Fixture::new();
    let state = board();
    let session = fixture.create(state.clone());
    std::fs::remove_file(fixture.yaml(&session)).expect("remove runtime.yaml");

    assert_eq!(value(&fixture.loaded(&session)), value(&state));
}

#[test]
fn every_edit_of_the_board_reads_back_from_the_index() {
    let fixture = Fixture::new();
    let mut state = board();
    let session = fixture.create(state.clone());
    let edits: [fn(&mut RuntimeState); 6] = [
        |state| state.workspaces[0].panels[0].position = Some([300.0, 400.0]),
        |state| state.workspaces[1].panels.push(panel("added", PanelKind::Shell)),
        |state| {
            state.workspaces[0].panels.remove(0);
        },
        |state| state.workspaces.swap(0, 2),
        |state| {
            state.workspaces.remove(1);
        },
        |state| state.workspaces[0].name = "Renamed".into(),
    ];

    for edit in edits {
        edit(&mut state);
        fixture.store.save_runtime_state(&session, &state).expect("save edit");

        assert_eq!(value(&indexed(&fixture.index(&session))), value(&state));
    }
    assert_eq!(
        query::<i64>(&fixture.index(&session), "SELECT count(*) FROM workspaces"),
        2
    );
}

#[test]
fn a_session_without_an_index_loads_runtime_yaml_untouched_and_the_next_save_imports_it() {
    let fixture = Fixture::new();
    let state = board();
    let session = fixture.create(state.clone());
    let session_dir = fixture.home.session_dir(&session);
    fixture.store.index.forget(&session);
    for name in index_files(&session_dir) {
        std::fs::remove_file(session_dir.join(name)).expect("remove index file");
    }
    let yaml = std::fs::read(fixture.yaml(&session)).expect("runtime.yaml");

    assert_eq!(value(&fixture.loaded(&session)), value(&state));
    assert!(index_files(&session_dir).is_empty(), "a load must not create an index");
    assert_eq!(std::fs::read(fixture.yaml(&session)).expect("runtime.yaml"), yaml);

    fixture
        .store
        .save_runtime_state(&session, &state)
        .expect("save after the upgrade");

    assert_eq!(value(&indexed(&fixture.index(&session))), value(&state));
    assert_eq!(std::fs::read(fixture.yaml(&session)).expect("runtime.yaml"), yaml);
}

#[test]
fn runtime_yaml_written_by_an_earlier_horizon_wins_over_the_index() {
    let fixture = Fixture::new();
    let session = fixture.create(board());
    let mut earlier = board();
    earlier.workspaces[0].name = "Changed by an earlier Horizon".into();
    std::fs::write(fixture.yaml(&session), earlier.to_yaml().expect("yaml")).expect("write runtime.yaml");

    assert_eq!(value(&fixture.loaded(&session)), value(&earlier));
}

#[test]
fn a_damaged_index_falls_back_to_runtime_yaml_and_a_save_sets_it_aside() {
    const DAMAGE: &[u8] = b"synthetic damage, not a database";
    let fixture = Fixture::new();
    let state = board();
    let session = fixture.create(state.clone());
    fixture.store.index.forget(&session);
    std::fs::write(fixture.index(&session), DAMAGE).expect("damage index");

    assert_eq!(value(&fixture.loaded(&session)), value(&state));

    fixture
        .store
        .save_runtime_state(&session, &state)
        .expect("save over a damaged index");

    assert_eq!(value(&indexed(&fixture.index(&session))), value(&state));
    let session_dir = fixture.home.session_dir(&session);
    let aside: Vec<String> = index_files(&session_dir)
        .into_iter()
        .filter(|name| name.contains(".damaged-") && name.ends_with(|last: char| last.is_ascii_digit()))
        .collect();
    assert_eq!(aside.len(), 1, "{:?}", index_files(&session_dir));
    assert_eq!(
        std::fs::read(session_dir.join(&aside[0])).expect("damaged copy"),
        DAMAGE
    );
}

#[test]
fn an_index_without_the_tables_of_its_version_is_set_aside_and_rebuilt() {
    damage_is_set_aside_and_rebuilt("DROP TABLE panels");
}

#[test]
fn an_index_with_a_row_that_does_not_decode_is_set_aside_and_rebuilt() {
    damage_is_set_aside_and_rebuilt("UPDATE panels SET format = 'synthetic' WHERE seq = 0");
}

#[test]
fn an_index_with_an_unknown_schema_version_is_set_aside_and_rebuilt() {
    damage_is_set_aside_and_rebuilt("PRAGMA user_version = -1");
}

/// The migrations of a later Horizon: those of this Horizon and one more.
fn with_next_version() -> Vec<&'static str> {
    MIGRATIONS
        .iter()
        .copied()
        .chain(["ALTER TABLE board ADD COLUMN note TEXT; CREATE TABLE notes (id INTEGER PRIMARY KEY) STRICT;"])
        .collect()
}

#[test]
fn an_older_index_migrates_to_the_next_version_and_keeps_its_rows() {
    let fixture = Fixture::new();
    let session = fixture.create(board());
    fixture.store.index.forget(&session);
    let path = fixture.index(&session);
    let next = with_next_version();
    let panels = query::<i64>(&path, "SELECT count(*) FROM panels");

    drop(open_for_write_with(&path, &next).expect("migrate an older index"));

    assert_eq!(
        query::<i32>(&path, "PRAGMA user_version"),
        i32::try_from(next.len()).expect("version")
    );
    assert_eq!(query::<Option<String>>(&path, "SELECT note FROM board"), None);
    assert_eq!(query::<i64>(&path, "SELECT count(*) FROM notes"), 0);
    assert_eq!(query::<i64>(&path, "SELECT count(*) FROM panels"), panels);
}

#[test]
fn an_older_index_without_the_tables_of_its_version_is_damage_before_the_migration() {
    older_damage_is_found_before_the_migration("DROP TABLE board");
}

#[test]
fn an_older_index_with_a_table_that_its_version_does_not_make_is_damage_before_the_migration() {
    older_damage_is_found_before_the_migration("CREATE TABLE notes (text TEXT)");
}

#[test]
fn an_older_index_with_another_definition_of_its_objects_is_damage_before_the_migration() {
    // The same names, columns and types as version 1, with other indexed columns or constraints.
    older_damage_is_found_before_the_migration(
        "DROP INDEX workspaces_by_local_id; CREATE INDEX workspaces_by_local_id ON workspaces (seq)",
    );
    older_damage_is_found_before_the_migration(
        "DROP TABLE board; CREATE TABLE board (id INTEGER PRIMARY KEY, format TEXT NOT NULL, \
         data TEXT NOT NULL, yaml_digest TEXT, saved_at INTEGER NOT NULL) STRICT",
    );
}

/// Damages the index of a saved board with `sql`. The check finds it before the migration
/// to the next version, which could otherwise fail on it with a plain `SQLITE_ERROR`.
fn older_damage_is_found_before_the_migration(sql: &str) {
    let fixture = Fixture::new();
    let session = fixture.create(board());
    fixture.store.index.forget(&session);
    let path = fixture.index(&session);
    Connection::open(&path)
        .expect("open index")
        .execute_batch(sql)
        .expect("damage the index");

    let error = open_for_write_with(&path, &with_next_version()).expect_err("damaged older index");

    assert!(matches!(error, IndexError::Damaged(_)), "{error}");
    assert!(error.is_damage());
    assert_eq!(query::<i32>(&path, "PRAGMA user_version"), SCHEMA_VERSION);
}

/// Damages the index of a saved board with `sql`. A load then falls back to
/// runtime.yaml, and a save sets the index aside and builds a new one.
fn damage_is_set_aside_and_rebuilt(sql: &str) {
    let fixture = Fixture::new();
    let state = board();
    let session = fixture.create(state.clone());
    fixture.store.index.forget(&session);
    Connection::open(fixture.index(&session))
        .expect("open index")
        .execute_batch(sql)
        .expect("damage the index");

    assert_eq!(value(&fixture.loaded(&session)), value(&state));
    fixture
        .store
        .save_runtime_state(&session, &state)
        .expect("save over a damaged index");

    assert_eq!(value(&indexed(&fixture.index(&session))), value(&state));
    let aside = index_files(&fixture.home.session_dir(&session))
        .into_iter()
        .filter(|name| name.contains(".damaged-") && name.ends_with(|last: char| last.is_ascii_digit()))
        .count();
    assert_eq!(aside, 1);
}

#[test]
fn an_index_from_a_newer_horizon_is_refused_and_never_changed() {
    let fixture = Fixture::new();
    let state = board();
    let session = fixture.create(state.clone());
    fixture.store.index.forget(&session);
    Connection::open(fixture.index(&session))
        .expect("open index")
        .pragma_update(None, "user_version", SCHEMA_VERSION + 1)
        .expect("mark newer");
    let newer = std::fs::read(fixture.index(&session)).expect("newer index");

    let error = fixture.store.resume_session(&session).expect_err("newer index");
    assert!(error.to_string().contains("newer"), "{error}");
    fixture
        .store
        .save_runtime_state(&session, &state)
        .expect("runtime.yaml is still saved");

    assert_eq!(std::fs::read(fixture.index(&session)).expect("newer index"), newer);
}

#[test]
fn a_value_that_json_cannot_carry_is_kept_as_yaml() {
    let fixture = Fixture::new();
    let mut state = board();
    state.workspaces[0].panels[0].position = Some([f32::NAN, 5.0]);
    let session = fixture.create(state);

    let format: String = query(
        &fixture.index(&session),
        "SELECT format FROM panels WHERE local_id = 'shell'",
    );
    assert_eq!(format, "yaml");
    let position = indexed(&fixture.index(&session)).workspaces[0].panels[0]
        .position
        .expect("position");
    assert!(position[0].is_nan());
    assert!((position[1] - 5.0).abs() < f32::EPSILON);
}

#[test]
fn two_processes_that_save_the_same_session_keep_the_last_board() {
    let fixture = Fixture::new();
    let mut state = board();
    let session = fixture.create(state.clone());
    let other = fixture.other_process();

    for round in 0..4_u8 {
        state.workspaces[0].name = format!("Round {round}");
        let store = if round % 2 == 0 { &other } else { &fixture.store };
        store.save_runtime_state(&session, &state).expect("save");
    }

    assert_eq!(value(&indexed(&fixture.index(&session))), value(&state));
    assert_eq!(value(&fixture.loaded(&session)), value(&state));
}

#[test]
fn deleting_a_session_closes_and_removes_its_index() {
    let fixture = Fixture::new();
    let session = fixture.create(board());
    fixture.create(board());

    fixture.store.delete_session(&session).expect("delete session");

    assert!(!fixture.home.session_dir(&session).exists());
}

#[test]
fn legacy_thread_marks_load_without_error_from_runtime_index_and_yaml() {
    let fixture = Fixture::new();
    let state = board();
    let session = fixture.create(state.clone());

    let conn = Connection::open(fixture.index(&session)).expect("open runtime index");
    let raw_board: String = conn
        .query_row("SELECT data FROM board WHERE id = 1", [], |row| row.get(0))
        .expect("read board row");
    let mut board_json: Value = serde_json::from_str(&raw_board).expect("parse board json");
    board_json["thread_marks"] = serde_json::json!({
        "pinned": [{"kind": "claude", "session_id": "saved-session"}],
        "resolved": [{"kind": "codex", "session_id": "resolved-session"}],
    });
    conn.execute(
        "UPDATE board SET data = ?1 WHERE id = 1",
        [serde_json::to_string(&board_json).expect("encode board json")],
    )
    .expect("update board row");
    drop(conn);

    assert_eq!(
        indexed(&fixture.index(&session)).to_yaml().expect("indexed yaml"),
        state.to_yaml().expect("expected yaml")
    );

    let yaml = format!(
        "{}\nthread_marks:\n  pinned:\n    - kind: claude\n      session_id: saved-session\n",
        state.to_yaml().expect("serialize yaml")
    );
    std::fs::write(fixture.yaml(&session), yaml).expect("write legacy yaml");
    let loaded = fixture.loaded(&session);
    assert_eq!(loaded.workspaces.len(), state.workspaces.len());
    assert_eq!(loaded.active_workspace_local_id, state.active_workspace_local_id);
}

#[test]
fn panel_text_size_round_trips_through_runtime_index_without_schema_change() {
    let fixture = Fixture::new();
    let mut state = board();
    state.workspaces[0].panels[1].text_size = Some(150);
    let session = fixture.create(state.clone());

    let from_index = indexed(&fixture.index(&session));
    assert_eq!(from_index.workspaces[0].panels[1].text_size, Some(150));
    assert_eq!(from_index.workspaces[0].panels[0].text_size, None);

    let from_store = fixture.loaded(&session);
    assert_eq!(from_store.workspaces[0].panels[1].text_size, Some(150));
    assert_eq!(from_store.workspaces[0].panels[0].text_size, None);
}

#[test]
fn a_panel_row_of_a_removed_agent_loads_as_a_shell_and_the_next_save_replaces_the_row() {
    for (format, kind) in [("json", "open_code"), ("yaml", "kilo_code")] {
        let fixture = Fixture::new();
        let state = board();
        let session = fixture.create(state.clone());
        let index = fixture.index(&session);
        let text = "SELECT data FROM panels WHERE local_id = 'agent'";
        let mut row: Value = serde_json::from_str(&query::<String>(&index, text)).expect("panel row");
        row["kind"] = kind.into();
        row["session_binding"]["kind"] = kind.into();
        let data = if format == "json" {
            row.to_string()
        } else {
            serde_yaml::to_string(&row).expect("YAML row")
        };
        Connection::open(&index)
            .expect("open index")
            .execute(
                "UPDATE panels SET kind = ?1, format = ?2, data = ?3 WHERE local_id = 'agent'",
                [kind, format, data.as_str()],
            )
            .expect("write the row of an earlier Horizon");
        std::fs::remove_file(fixture.yaml(&session)).expect("remove runtime.yaml");

        let loaded = fixture.loaded(&session);

        let mut expected = state;
        let agent = &mut expected.workspaces[0].panels[1];
        *agent = PanelState {
            local_id: agent.local_id.clone(),
            name: agent.name.clone(),
            kind: PanelKind::Shell,
            cwd: agent.cwd.clone(),
            position: agent.position,
            size: agent.size,
            ..PanelState::default()
        };
        assert_eq!(value(&loaded), value(&expected), "{kind} as {format}");

        fixture
            .store
            .save_runtime_state(&session, &loaded)
            .expect("save the board");
        let saved = "SELECT kind FROM panels WHERE local_id = 'agent'";
        assert_eq!(query::<String>(&index, saved), "shell");
        assert!(!query::<String>(&index, text).contains(kind));
    }
}

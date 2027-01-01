use super::super::agy as loader;
use super::*;

#[test]
fn provider_catalog_presence_includes_agy_panels() {
    let runtime_state = RuntimeState {
        workspaces: vec![WorkspaceState {
            panels: vec![PanelState {
                kind: PanelKind::Agy,
                resume: PanelResume::Session {
                    session_id: "agy-pinned".into(),
                },
                ..PanelState::default()
            }],
            ..WorkspaceState::default()
        }],
        ..RuntimeState::default()
    };

    assert!(AgentSessionCatalog::has_provider_panel(&runtime_state, PanelKind::Agy));
    assert!(!AgentSessionCatalog::has_provider_panel(
        &runtime_state,
        PanelKind::Claude
    ));
}

#[test]
fn load_agy_sessions_reads_top_level_conversations_from_summaries_db() {
    let temp_dir = tempfile::tempdir().expect("temp dir");
    let sqlite_path = temp_dir.path().join("conversation_summaries.db");
    let conn = Connection::open(&sqlite_path).expect("sqlite");
    conn.execute_batch(
        "\
CREATE TABLE conversation_summaries (
    conversation_id TEXT PRIMARY KEY,
    title TEXT NOT NULL DEFAULT '',
    last_modified_time DATETIME NOT NULL,
    workspace_uris TEXT NOT NULL,
    parent_conversation_id TEXT NOT NULL DEFAULT '',
    nesting_depth INTEGER NOT NULL DEFAULT 0
);
INSERT INTO conversation_summaries (conversation_id, title, last_modified_time, workspace_uris, parent_conversation_id, nesting_depth) VALUES
('agy-older', 'Older task', '2026-11-29 10:00:00+00:00', '[\"file:///repo\"]', '', 0),
('agy-newer', 'Newer task', '2026-11-30 06:52:06.123000000+00:00', '[\"file:///repo\"]', '', 0),
('agy-subagent', 'Child task', '2026-11-30 07:00:00+00:00', '[\"file:///repo\"]', 'agy-newer', 1),
('agy-untitled', '', '2026-11-28 08:00:00+00:00', '[\"file:///other\"]', '', 0);
",
    )
    .expect("seed");

    let sessions = loader::load_agy_sessions_from_path(&sqlite_path).expect("agy sessions");

    assert_eq!(sessions.len(), 3);
    assert_eq!(sessions[0].kind, PanelKind::Agy);
    assert_eq!(sessions[0].session_id, "agy-newer");
    assert_eq!(sessions[0].cwd, stored_cwd("/repo"));
    assert_eq!(sessions[0].label.as_deref(), Some("Newer task"));
    assert!(sessions[0].updated_at > sessions[1].updated_at);
    assert!(sessions[0].interactive);

    assert_eq!(sessions[1].session_id, "agy-older");
    assert_eq!(sessions[1].label.as_deref(), Some("Older task"));

    assert_eq!(sessions[2].session_id, "agy-untitled");
    assert_eq!(sessions[2].cwd, stored_cwd("/other"));
    assert_eq!(sessions[2].label.as_deref(), Some("Agy session"));
}

#[test]
fn load_agy_sessions_treats_missing_table_as_empty() {
    let temp_dir = tempfile::tempdir().expect("temp dir");
    let sqlite_path = temp_dir.path().join("conversation_summaries.db");
    let conn = Connection::open(&sqlite_path).expect("sqlite");
    conn.execute_batch("CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);")
        .expect("seed");

    let sessions = loader::load_agy_sessions_from_path(&sqlite_path).expect("agy sessions");

    assert!(sessions.is_empty());
}

#[test]
fn find_session_transcript_in_home_resolves_agy_brain_log_and_rejects_traversal() {
    let temp = tempfile::tempdir().expect("temp dir");
    let log = temp
        .path()
        .join(".gemini/antigravity-cli/brain/session-42/.system_generated/logs/transcript_full.jsonl");
    std::fs::create_dir_all(log.parent().expect("logs dir")).expect("mkdir");
    std::fs::write(&log, "{}\n").expect("write log");

    assert_eq!(
        AgentSessionCatalog::find_session_transcript_in_home(temp.path(), PanelKind::Agy, "session-42"),
        Some(log)
    );
    assert_eq!(
        AgentSessionCatalog::find_session_transcript_in_home(temp.path(), PanelKind::Agy, "missing"),
        None
    );
    assert_eq!(
        AgentSessionCatalog::find_session_transcript_in_home(temp.path(), PanelKind::Agy, "../session-42"),
        None
    );
}

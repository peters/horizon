use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use rusqlite::Connection;

use crate::{PanelId, PanelKind};

use super::super::super::repository::MAX_JSONL_SCAN_BYTES;
use super::super::codex::{CODEX_RUNNING_WINDOW_MS, CodexHelpersCache, CodexLookupContext};
use super::super::scan::current_uid;
use super::super::{HelperLookup, HelperState, HelpersCache};
use super::user_line;

fn create_codex_helpers_db(db_path: &std::path::Path, now_ms: i64) {
    let conn = Connection::open(db_path).expect("open sqlite");
    conn.execute_batch(
        "CREATE TABLE thread_spawn_edges (
            parent_thread_id TEXT NOT NULL,
            child_thread_id TEXT NOT NULL,
            status TEXT
        );
        CREATE TABLE threads (
            id TEXT PRIMARY KEY,
            agent_nickname TEXT,
            agent_role TEXT,
            model TEXT,
            reasoning_effort TEXT,
            tokens_used INTEGER,
            updated_at_ms INTEGER
        );",
    )
    .expect("schema");

    let recent_ms = now_ms - 2 * 60_000;
    let old_ms = now_ms - i64::try_from(CODEX_RUNNING_WINDOW_MS).expect("window") - 60_000;
    conn.execute(
        "INSERT INTO threads VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        rusqlite::params![
            "child-live",
            "Build\u{202E}check",
            "worker",
            "gpt-6.2-astra",
            "high",
            125_000i64,
            recent_ms
        ],
    )
    .expect("insert live");
    conn.execute(
        "INSERT INTO threads VALUES (?1, NULL, ?2, ?3, ?4, ?5, ?6)",
        rusqlite::params!["child-old", "explorer", "gpt-6.2-mini", "medium", 400_000i64, old_ms],
    )
    .expect("insert old");
    conn.execute(
        "INSERT INTO thread_spawn_edges VALUES ('parent-1', 'child-live', 'open'), ('parent-1', 'child-old', 'open')",
        [],
    )
    .expect("edges");
}

#[test]
fn codex_helpers_use_updated_at_ms_ignore_status_and_cache_unchanged_db() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("state_5.sqlite");
    let now_ms = 1_796_904_000_000i64;
    create_codex_helpers_db(&db_path, now_ms);

    let opens = AtomicUsize::new(0);
    let mut cache = CodexHelpersCache::default();
    let now_u64 = u64::try_from(now_ms).expect("now");

    let first = cache
        .resolve_db_path(
            &db_path,
            CodexLookupContext {
                session_id: "parent-1",
                parent_lives: true,
                now_ms: now_u64,
                expected_uid: current_uid(),
                session_scan_budget: MAX_JSONL_SCAN_BYTES,
                open_count: Some(&opens),
                base_counters: None,
            },
        )
        .expect("codex helpers");
    assert!(first.complete);
    assert_eq!(opens.load(Ordering::Relaxed), 1);
    assert_eq!(first.running_count(), 1);
    assert_eq!(first.ended_count, 1);
    // Without `rollout_path` in the database, helper token counts are not known.
    assert!(first.ended_tokens.is_zero());
    assert!(first.rows.iter().all(|row| row.tokens.is_none()));
    assert_eq!(first.rows[0].id, "child-live");
    assert_eq!(first.rows[0].name, "Buildcheck");
    assert_eq!(first.rows[0].kind, "worker");
    assert_eq!(first.rows[0].model.as_deref(), Some("gpt-6.2-astra"));
    assert_eq!(first.rows[0].state, HelperState::Running);
    assert_eq!(first.rows[1].id, "child-old");
    assert_eq!(first.rows[1].name, "explorer");
    assert_eq!(first.rows[1].state, HelperState::Ended);

    for step in 1..=5u64 {
        let later = cache
            .resolve_db_path(
                &db_path,
                CodexLookupContext {
                    session_id: "parent-1",
                    parent_lives: true,
                    now_ms: now_u64 + step * 3 * 60_000,
                    expected_uid: current_uid(),
                    session_scan_budget: MAX_JSONL_SCAN_BYTES,
                    open_count: Some(&opens),
                    base_counters: None,
                },
            )
            .expect("cached");
        if step * 3 + 2 > 10 {
            assert_eq!(later.running_count(), 0);
            assert_eq!(later.ended_count, 2);
        }
    }
    assert_eq!(opens.load(Ordering::Relaxed), 1);

    let dead_parent = cache
        .resolve_db_path(
            &db_path,
            CodexLookupContext {
                session_id: "parent-1",
                parent_lives: false,
                now_ms: now_u64,
                expected_uid: current_uid(),
                session_scan_budget: MAX_JSONL_SCAN_BYTES,
                open_count: Some(&opens),
                base_counters: None,
            },
        )
        .expect("dead parent");
    assert_eq!(dead_parent.running_count(), 0);
    assert_eq!(dead_parent.ended_count, 2);
    assert_eq!(opens.load(Ordering::Relaxed), 1);
}

#[test]
fn codex_database_without_spawn_edges_table_returns_not_known() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("state_5.sqlite");
    let conn = Connection::open(&db_path).expect("open sqlite");
    conn.execute_batch("CREATE TABLE threads (id TEXT PRIMARY KEY, updated_at_ms INTEGER);")
        .expect("schema without edges");
    drop(conn);

    let mut cache = CodexHelpersCache::default();
    let result = cache.resolve_db_path(
        &db_path,
        CodexLookupContext {
            session_id: "parent-1",
            parent_lives: true,
            now_ms: 1_796_904_000_000,
            expected_uid: current_uid(),
            session_scan_budget: MAX_JSONL_SCAN_BYTES,
            open_count: None,
            base_counters: None,
        },
    );
    assert_eq!(result, None, "missing table must report not known, never zero");
}

#[test]
fn antigravity_and_other_agents_report_not_known_never_zero() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut cache = HelpersCache::default();
    for kind in [
        PanelKind::Agy,
        PanelKind::Pi,
        PanelKind::Grok,
        PanelKind::OpenCode,
        PanelKind::KiloCode,
        PanelKind::Shell,
    ] {
        let result = cache.resolve(HelperLookup {
            kind,
            user_home: Some(dir.path()),
            session_id: Some("sess-1"),
            transcript_path: None,
            parent_lives: true,
            now_ms: 1_796_904_000_000,
            now: Instant::now(),
        });
        assert_eq!(result, None, "{kind:?} must report not known");
    }
}

#[test]
fn session_facts_cache_resolves_open_panels_and_omits_unsupported_kinds() {
    use crate::agent_work::{SessionFactsCache, WatchedAgentPoll, WatchedPanelGitTarget, WorkStore};

    let temp = tempfile::tempdir().expect("home");
    let store = WorkStore::new(&temp.path().join(".horizon"));

    let claude_project = temp.path().join(".claude/projects/demo");
    let claude_subagents = claude_project.join("sess-c1/subagents");
    fs::create_dir_all(&claude_subagents).expect("claude dirs");
    fs::write(claude_project.join("sess-c1.jsonl"), "{}\n").expect("claude transcript");
    fs::write(
        claude_subagents.join("agent-h1.jsonl"),
        user_line("2026-12-28T10:00:00.000Z"),
    )
    .expect("helper jsonl");
    fs::write(
        claude_subagents.join("agent-h1.meta.json"),
        r#"{"name":"Check docs","agentType":"Explore"}"#,
    )
    .expect("helper meta");

    let codex_dir = temp.path().join(".codex");
    fs::create_dir_all(&codex_dir).expect("codex dir");
    let db = Connection::open(codex_dir.join("state_5.sqlite")).expect("codex db");
    db.execute_batch(
        "CREATE TABLE thread_spawn_edges (parent_thread_id TEXT, child_thread_id TEXT, status TEXT);
         CREATE TABLE threads (id TEXT PRIMARY KEY, rollout_path TEXT, source TEXT, title TEXT, cwd TEXT,
             updated_at INTEGER, archived INTEGER, agent_nickname TEXT, agent_role TEXT, model TEXT,
             reasoning_effort TEXT, tokens_used INTEGER, updated_at_ms INTEGER);",
    )
    .expect("schema");
    let now_ms = crate::panel::current_unix_millis();
    db.execute(
        "INSERT INTO threads VALUES ('codex-child', '', '{}', '', '', 0, 0, 'Triage', 'worker', 'gpt-6.2-astra', 'high', 5000, ?1)",
        rusqlite::params![now_ms],
    )
    .expect("child");
    db.execute(
        "INSERT INTO thread_spawn_edges VALUES ('codex-parent', 'codex-child', 'open')",
        [],
    )
    .expect("edge");
    drop(db);

    let targets = vec![
        WatchedPanelGitTarget {
            local_id: "p-claude".to_owned(),
            kind: PanelKind::Claude,
            cwd: None,
            session_id: Some("sess-c1".to_owned()),
            work_owner_token: None,
        },
        WatchedPanelGitTarget {
            local_id: "p-codex".to_owned(),
            kind: PanelKind::Codex,
            cwd: None,
            session_id: Some("codex-parent".to_owned()),
            work_owner_token: None,
        },
        WatchedPanelGitTarget {
            local_id: "p-agy".to_owned(),
            kind: PanelKind::Agy,
            cwd: None,
            session_id: Some("agy-1".to_owned()),
            work_owner_token: None,
        },
    ];
    let poll = WatchedAgentPoll {
        entries: vec![
            (PanelId(1), "p-claude".to_owned(), None),
            (PanelId(2), "p-codex".to_owned(), None),
            (PanelId(3), "p-agy".to_owned(), None),
        ],
        ..WatchedAgentPoll::default()
    };

    let mut cache = SessionFactsCache::default();
    let resolved = cache.resolve_with_briefs(&store, Some(temp.path()), &targets, &poll);
    assert_eq!(resolved.helpers["p-claude"].running_count(), 1);
    assert_eq!(resolved.helpers["p-claude"].rows[0].name, "Check docs");
    assert_eq!(resolved.helpers["p-codex"].running_count(), 1);
    assert_eq!(resolved.helpers["p-codex"].rows[0].name, "Triage");
    assert!(!resolved.helpers.contains_key("p-agy"));
}
